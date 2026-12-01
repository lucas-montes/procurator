# Procurator CI config: a plain attribute set, no imports
# (spec: context/specs/ci-service.md, "Repo config").
{
  ci = {
    checks = "all";       # every checks.<system>.* in flake.nix
    reruns = 0;
  };

  deploy = {
    # Non-null turns deploys on. A run on `branch` that passes deploys the
    # flake's `procuratorDeployment`: here the prod release (format 2).
    # The monolith with an embedded control plane publishes in process and
    # only reads this as "on"; without one, the run's result is POSTed here.
    url = "http://127.0.0.1:7000/deploy";
    branch = "main";
  };
}
