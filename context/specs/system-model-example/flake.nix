# DESIGN EXAMPLE — the system-model schema as agreed so far (2026-11-26).
# Not implemented: nothing here evaluates yet. Spec:
# ../system-model.md ("Schema (v1)", decisions list).
#
# A repo (an online shop: a Python API, a worker, postgres, redis) with its
# whole system in ./procurator/. One definition for local, staging and prod.
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-25.11";
    procurator.url = "github:crocoder-dev/procurator";
  };

  outputs = { self, nixpkgs, procurator, ... }:
    let
      system = "x86_64-linux";
      shop = procurator.libs.${system}.mkSystem {
        name = "shop";                     # part of every name: <service>.<env>.shop.internal
        modules = [ ./procurator ];        # the directory (its default.nix imports the rest)
      };
    in {
      # What `pcr stack up` runs (processes) and `pcr stack up --vm` boots.
      stack = shop.stack;

      # What the CI deploys (a release per environment; built the same way
      # for each, only the environment name differs).
      procuratorRelease = shop.releases;   # { staging = …; prod = …; }

      # The CI runs flake checks; this one fails on invalid declarations.
      checks.${system}.procurator-system = shop.check;
    };
}
