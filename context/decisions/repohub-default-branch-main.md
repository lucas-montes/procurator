# Decision: repohub creates bare repos with `main` as the default branch

Date: 2026-11-30. Status: done (`repo_outils/src/git/process.rs`, `create_bare_repo`: `git init --bare --shared=group --initial-branch=main`).

- **Why:**
  - The CI reads repo settings (`procurator.nix`: `deploy`, `ci.cache`, webhooks) from the bare repo's default branch head (`HEAD`), and `deploy.branch` defaults to `main`.
  - Without the flag, git's own default (`master` on this host) made `HEAD` point at a branch nobody pushed.
  - A missing config there is not an error: the run used defaults. Pushes to `main` passed CI and silently never deployed.
- **Applies to new repos only.** Fix an existing bare repo with `git --git-dir <repo> symbolic-ref HEAD refs/heads/main`.
- **Not changed:** `clone_into_bare` keeps the remote's default branch.
