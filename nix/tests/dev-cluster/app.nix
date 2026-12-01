# The app the dev cluster deploys: a system (mkSystem, format 2) of one
# service, `hello`, serving a page on its `http` port in VM `hello`, with a
# health check. The CI deploys its prod release.
#
# Evaluated twice, and both must give the same derivations:
#   - on the host, by ./default.nix, which prebuilds the outputs into the
#     monolith's store (the test VMs are offline);
#   - in the monolith, by the CI, from the flake ./default.nix pushes, whose
#     inputs are the same store paths (nixpkgs and this `nix/` directory).
# So nothing here may depend on the pushed repo's own files.
{
  nixpkgs,
  system ? "x86_64-linux",
}: let
  pkgs = nixpkgs.legacyPackages.${system};
  pLibs = import ../../lib {inherit pkgs nixpkgs system;};

  page = pkgs.writeTextDir "index.html" "hello from the dev cluster\n";

  hello = pLibs.mkSystem {
    name = "hello";
    environments = ["prod"];
    modules = [
      {
        services.hello = {
          package = pkgs.busybox;
          cmd = "busybox httpd -f -p 8000 -h ${page}";
          ports.http = 8000;
          healthcheck = {
            test = ["CMD-SHELL" "busybox wget -q -O /dev/null http://127.0.0.1:8000/"];
            interval_secs = 5;
          };
        };
        vms.hello = {
          services = ["hello"];
          worker = "worker-1";
          memoryMiB = 512;
        };
      }
    ];
  };
in {
  checks.${system}.page = pkgs.runCommand "dev-cluster-page" {} ''
    grep -q "hello from the dev cluster" ${page}/index.html
    touch $out
  '';

  procuratorDeployment = hello.releases.prod;
}
