{
  pkgs,
  flake-utils,
  packages,
}:
let
  inherit (packages) worker cli;

  # The host worker's config (worker-1, `nix run .#dev-worker-host`). The
  # helpers below default to its addresses, TLS and secret, so they work
  # against it with no flags.
  devWorkerConfig = builtins.fromJSON (builtins.readFile ../../dev/worker.json);

  workerAddr = devWorkerConfig.rpc_listen_addr;

  # Local-dev TLS material, at the paths dev/worker.json names. Generated
  # on first run by the dev-worker-host wrapper.
  devTlsCertPath = devWorkerConfig.proxy.tls_cert_path;
  devTlsKeyPath  = devWorkerConfig.proxy.tls_key_path;
  devTlsDir      = builtins.dirOf devTlsCertPath;

  # Override at runtime with environment vars (see `worker-curl` below).
  devJwtSecret = devWorkerConfig.proxy.jwt_hs256_secret;

  # Dev hostname for the proxy. The self-signed cert uses a wildcard CN
  # `*.worker.local` so subdomain-based Host headers (`<vm-id>.worker.local`)
  # pass TLS verification. We tell curl to resolve the subdomain to 127.0.0.1
  # via `--resolve`, keeping TLS verification honest without a real DNS entry.
  devProxyHost = devWorkerConfig.proxy.base_domain;
  devProxyPort = (builtins.elemAt
    (pkgs.lib.splitString ":" devWorkerConfig.proxy.public_listen_addr) 1);

  mkAppWithDescription =
    drv: description:
    (flake-utils.lib.mkApp { inherit drv; })
    // {
      # nix ≥2.32 accepts `meta` on apps; a bare `description` attribute
      # makes `nix flake check` fail.
      meta = { inherit description; };
    };

  # Mints a HS256 JWT bound to `$VM_ID` and a secret read from
  # `$PCR_JWT_SECRET` (caller is responsible for both). Sets `$TOKEN`.
  # The token carries a short `exp` (10 minutes from now) because the
  # worker enforces expiry (see `worker/src/proxy/core.rs`).
  # Shared by `worker-curl` and `worker-token` so the algorithm has one
  # implementation.
  mintJwtSnippet = ''
    b64url() { ${pkgs.openssl}/bin/openssl base64 -A | tr -- '+/' '-_' | tr -d '='; }
    HEADER=$(printf '%s' '{"alg":"HS256","typ":"JWT"}' | b64url)
    # The worker accepts exactly one VM per token (`vm_id`) and requires
    # `exp`; 10 minutes is enough for ad-hoc curl/SDK usage.
    EXP=$(( $(${pkgs.coreutils}/bin/date +%s) + 600 ))
    PAYLOAD=$(printf '{"vm_id":"%s","exp":%d}' "$VM_ID" "$EXP" | b64url)
    SIG=$(printf '%s.%s' "$HEADER" "$PAYLOAD" \
          | ${pkgs.openssl}/bin/openssl dgst -sha256 -hmac "$SECRET" -binary \
          | b64url)
    TOKEN="$HEADER.$PAYLOAD.$SIG"
  '';

  # ── dev-worker-host ────────────────────────────────────────────────────
  # worker-1 on this machine, for the `cargo run` monolith, next to the
  # QEMU workers (`nix run .#dev-worker-<n>`). Run from the repo root: the
  # config is dev/worker.json, read at start (edit it without a rebuild),
  # and its paths are relative to the root.
  # Why sudo: the worker creates a TAP device per VM on br0.
  # Why an exact PATH: sudo resets PATH, and the worker runs
  # `cloud-hypervisor` (binary_path) and `nix-store` (boot files) by name.
  dev-worker-host-wrapper = pkgs.writeShellScriptBin "procurator-dev-worker-host" ''
    set -euo pipefail

    if [ ! -f dev/worker.json ]; then
      echo "[dev] run from the repository root (needs dev/worker.json)" >&2
      exit 1
    fi

    if [ ! -s "${devTlsCertPath}" ] || [ ! -s "${devTlsKeyPath}" ]; then
      echo "[dev] Generating self-signed TLS cert at ${devTlsDir}"
      mkdir -p "${devTlsDir}"
      # Wildcard cert so subdomain-based Host headers pass verification.
      # curl --resolve <vm-id>.worker.local:8443:127.0.0.1 matches the SAN.
      ${pkgs.openssl}/bin/openssl req -x509 -newkey rsa:2048 -nodes \
        -keyout "${devTlsKeyPath}" \
        -out    "${devTlsCertPath}" \
        -days 30 -subj "/CN=*.worker.local" \
        -addext "subjectAltName=DNS:*.worker.local,DNS:worker.local" \
        2>/dev/null
    fi

    echo "[dev] sudo: the worker creates TAP devices on br0"
    exec sudo ${pkgs.coreutils}/bin/env \
      PATH=${pkgs.lib.makeBinPath [pkgs.cloud-hypervisor pkgs.nix pkgs.coreutils]} \
      ${worker}/bin/worker dev/worker.json "$@"
  '';

  worker-test-wrapper = pkgs.writeShellScriptBin "procurator-worker-test" ''
    exec ${cli}/bin/pcr-worker-test --addr ${workerAddr} "$@"
  '';

  pcr-wrapper = pkgs.writeShellScriptBin "procurator-pcr" ''
    exec ${cli}/bin/pcr "$@"
  '';

  # ── worker-token ───────────────────────────────────────────────────────
  # Print a HS256 JWT for the given VM id, bound to a single VM with a
  # 10-minute expiry. Send it via `Authorization: Bearer <token>` or via
  # the cookie-bootstrap URL: `https://<vm-id>.worker.local:8443/__pcr/auth?token=<jwt>`.
  #
  # Usage:
  #   nix run .#worker-token -- <vm-id>
  worker-token-wrapper = pkgs.writeShellScriptBin "procurator-worker-token" ''
    set -euo pipefail

    if [ "$#" -lt 1 ]; then
      cat >&2 <<'EOF'
    usage: procurator-worker-token <vm-id>

    Prints a HS256 JWT bound to <vm-id> with a 10-minute `exp`, signed
    with $PCR_JWT_SECRET. Send it as `Authorization: Bearer <token>` or
    use the cookie-bootstrap URL:
      https://<vm-id>.worker.local:8443/__pcr/auth?token=<token>

    Env vars:
      PCR_JWT_SECRET  HS256 secret  (default: dev "change-me")
    EOF
      exit 64
    fi

    VM_ID="$1"; shift

    SECRET="''${PCR_JWT_SECRET:-${devJwtSecret}}"

    ${mintJwtSnippet}

    echo "$TOKEN"
  '';

  # ── worker-curl ────────────────────────────────────────────────────────
  # Hit the worker's TLS proxy with a JWT minted for the VM id you pass.
  # Uses subdomain-based routing: https://<vm-id>.worker.local:<port>/<path>
  #
  # Usage:
  #   nix run .#worker-curl -- <vm-id> <path> [extra curl args...]
  #
  # Examples:
  #   nix run .#worker-curl -- 019e16f4-... /doc
  #   nix run .#worker-curl -- 019e16f4-... /doc -s | jq '.paths | keys'
  #   nix run .#worker-curl -- 019e16f4-... /session -X POST \
  #     -H 'content-type: application/json' -d '{}'
  #   nix run .#worker-curl -- 019e16f4-... /event -N   # SSE
  #
  # Env-var overrides (defaults match `nix run .#dev-worker-host`):
  #   PCR_JWT_SECRET  HS256 secret              (default: dev "change-me")
  #   PCR_PROXY_HOST  Proxy hostname            (default: worker.local)
  #   PCR_PROXY_PORT  Proxy port                (default: 8443)
  #   PCR_CACERT      CA bundle for --cacert    (default: dev self-signed cert)
  worker-curl-wrapper = pkgs.writeShellScriptBin "procurator-worker-curl" ''
    set -euo pipefail

    if [ "$#" -lt 2 ]; then
      cat >&2 <<'EOF'
    usage: procurator-worker-curl <vm-id> <path> [curl-args...]

    Mints a HS256 JWT for the given VM id and curls the worker proxy
    via subdomain-based routing (https://<vm-id>.worker.local:<port>/<path>).
    Everything after <path> is forwarded verbatim to curl.

    Env vars:
      PCR_JWT_SECRET  HS256 secret              (default: dev "change-me")
      PCR_PROXY_HOST  Proxy hostname            (default: worker.local)
      PCR_PROXY_PORT  Proxy port                (default: 8443)
      PCR_CACERT      CA bundle for --cacert    (default: dev self-signed cert)
    EOF
      exit 64
    fi

    VM_ID="$1"; shift
    REQ_PATH="$1"; shift

    SECRET="''${PCR_JWT_SECRET:-${devJwtSecret}}"
    PROXY_HOST="''${PCR_PROXY_HOST:-${devProxyHost}}"
    PROXY_PORT="''${PCR_PROXY_PORT:-${devProxyPort}}"
    CACERT="''${PCR_CACERT:-${devTlsCertPath}}"

    if [ ! -s "$CACERT" ]; then
      echo "warning: CA bundle '$CACERT' is missing or empty;" >&2
      echo "         start the worker once (nix run .#dev-worker-host) to generate it," >&2
      echo "         or set PCR_CACERT to an existing file." >&2
    fi

    ${mintJwtSnippet}

    # Ensure path starts with '/'.
    case "$REQ_PATH" in
      /*) ;;
      *) REQ_PATH="/$REQ_PATH" ;;
    esac

    # Build the subdomain hostname: <vm-id>.worker.local
    SUBDOMAIN_HOST="''${VM_ID}.''${PROXY_HOST}"

    # `--resolve` forces <vm-id>.worker.local:8443 → 127.0.0.1, so TLS
    # verification uses the wildcard cert's SAN while we still hit localhost.
    exec ${pkgs.curl}/bin/curl \
      --cacert "$CACERT" \
      --resolve "''${SUBDOMAIN_HOST}:''${PROXY_PORT}:127.0.0.1" \
      -H "Authorization: Bearer $TOKEN" \
      "$@" \
      "https://''${SUBDOMAIN_HOST}:''${PROXY_PORT}''${REQ_PATH}"
  '';
  # ── worker-bootstrap-url ───────────────────────────────────────────────
  # Print a clickable browser URL that bootstraps cookie auth and redirects
  # into the VM's OpenCode console.
  #
  # Usage:
  #   nix run .#worker-bootstrap-url -- <vm-id>
  #
  # Env-var overrides:
  #   PCR_JWT_SECRET  HS256 secret              (default: dev "change-me")
  #   PCR_PROXY_HOST  Proxy hostname            (default: worker.local)
  #   PCR_PROXY_PORT  Proxy port                (default: 8443)
  #   PCR_JWT_EXP     Token lifetime in seconds  (default: 86400 = 24h)
  worker-bootstrap-url-wrapper = pkgs.writeShellScriptBin "procurator-worker-bootstrap-url" ''
    set -euo pipefail

    if [ "$#" -lt 1 ]; then
      echo "usage: procurator-worker-bootstrap-url <vm-id>" >&2
      exit 64
    fi

    VM_ID="$1"
    SECRET="''${PCR_JWT_SECRET:-${devJwtSecret}}"
    PROXY_HOST="''${PCR_PROXY_HOST:-${devProxyHost}}"
    PROXY_PORT="''${PCR_PROXY_PORT:-${devProxyPort}}"
    EXP_LIFETIME="''${PCR_JWT_EXP:-86400}"

    b64url() { ${pkgs.openssl}/bin/openssl base64 -A | tr -- '+/' '-_' | tr -d '='; }
    HEADER=$(printf '%s' '{"alg":"HS256","typ":"JWT"}' | b64url)
    EXP=$(( $(${pkgs.coreutils}/bin/date +%s) + EXP_LIFETIME ))
    PAYLOAD=$(printf '{"vm_id":"%s","exp":%d}' "$VM_ID" "$EXP" | b64url)
    SIG=$(printf '%s.%s' "$HEADER" "$PAYLOAD" \
          | ${pkgs.openssl}/bin/openssl dgst -sha256 -hmac "$SECRET" -binary \
          | b64url)
    TOKEN="$HEADER.$PAYLOAD.$SIG"

    echo "https://''${VM_ID}.''${PROXY_HOST}:''${PROXY_PORT}/__pcr/auth?token=''${TOKEN}&next=/console"
  '';
in
{
  apps = {
    pcr = mkAppWithDescription pcr-wrapper
      "Run the Procurator CLI (pcr) from the current workspace build";
    dev-worker-host = mkAppWithDescription dev-worker-host-wrapper
      "Run worker-1 on this machine for the `cargo run` monolith (dev/worker.json, sudo; generates dev TLS)";
    worker-test = mkAppWithDescription worker-test-wrapper
      "Run the test-only worker RPC CLI (read/list/create/delete)";
    worker-token = mkAppWithDescription worker-token-wrapper
      "Print a short-lived JWT bound to <vm-id> (for `Authorization: Bearer`)";
    worker-curl = mkAppWithDescription worker-curl-wrapper
      "curl the worker proxy with a JWT minted for <vm-id> <path> [curl-args...]";
    worker-bootstrap-url = mkAppWithDescription worker-bootstrap-url-wrapper
      "Print a clickable browser URL for cookie-bootstrap auth to <vm-id>";
  };
}
