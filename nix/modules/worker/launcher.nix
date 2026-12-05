# How the worker starts, on a NixOS host and in `nix run .#worker-1` alike:
# create its directories, create the dev certificate if asked, run the
# worker on its TOML config.
{ pkgs, cfg }:
let
  inherit (cfg.settings) proxy vmm;
in
pkgs.writeShellApplication {
  name = "procurator-worker";
  # nix-store: the worker substitutes the boot files a VM names
  # (worker/src/ch/factory.rs, substitute). A plain PATH, because sudo and
  # systemd-run reset it.
  runtimeInputs = [
    pkgs.coreutils
    pkgs.nix
  ]
  ++ pkgs.lib.optional cfg.devTls pkgs.openssl;
  text = ''
    mkdir -p ${vmm.state_dir} ${vmm.runtime_dir}
  ''
  + pkgs.lib.optionalString cfg.devTls ''
    if [ ! -e ${proxy.tls_cert_path} ] || [ ! -e ${proxy.tls_key_path} ]; then
      mkdir -p "$(dirname ${proxy.tls_cert_path})" "$(dirname ${proxy.tls_key_path})"
      # Wildcard, so `<vm-id>.<base_domain>` passes verification.
      openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
        -keyout ${proxy.tls_key_path} -out ${proxy.tls_cert_path} -days 365 \
        -subj "/CN=*.${proxy.base_domain}" \
        -addext "subjectAltName=DNS:*.${proxy.base_domain},DNS:localhost,IP:127.0.0.1" \
        2>/dev/null
    fi
  ''
  + ''
    exec ${cfg.package}/bin/worker ${cfg.configFile}
  '';
}
