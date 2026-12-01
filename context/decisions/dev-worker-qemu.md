# Decision: QEMU workers stand in for remote servers

Date: 2026-11-30. Status: done (`nix/dev/worker-vm.nix`, `nix run .#dev-worker-<n>`). Current state: [dev/local-dev.md](../dev/local-dev.md).

- **Shape (user, 2026-11-30):** most of the system runs on the main machine (the `cargo run` monolith, the console); workers run in QEMU VMs.
- **Test-only:** the QEMU workers are not part of the core app or product. Each replicates a remote server, isolated from the main machine.
- **Isolation:**
  - **Own store:** `useNixStoreImage`, `writableStore`, `writableStoreUseTmpfs = false`, `mountHostNixStore = false`. Deployments are substituted from the monolith's cache (`http://10.0.2.2:8081/public`, dev key `cache/cache-public.pem`), then cache.nixos.org. This is what makes the cache visible in a deploy; it needs [ci-deploy-push-scope.md](ci-deploy-push-scope.md).
  - **Network only:** the worker reaches the host's control plane and cache through QEMU's user network (`10.0.2.2`).
- **Several workers, each sized:** `worker-vm.nix` takes `{index, cores, memoryMiB, diskMiB}`; `devWorkers` in `flake.nix` lists them (worker 1 to 3, different sizes). Worker `n` is `worker-<n>`, ports 19530+n (journal), 18000+n (first VM's app), 18100+n (ingress), 7100+n (API), 2222+n (ssh). The host worker (`dev/worker.json`) is worker-1 on the same API and ingress ports; `dev-worker-1` stands in for it without root.
- **Logs to the console:** the worker logs to journald; `services.procurator.journalGateway` serves it; the console follows it with a `journal_gateway` source.
- **Considered, not built:** workers as VMs of a real worker (cloud-hypervisor inside cloud-hypervisor).
  - **Feasible, but needs:** nested KVM in the guest, a writable store in the image (`procurator.vm.storeImage.writable`, tmpfs upper today), the control plane reachable from the guest bridge, inventory entries, and NAT to the inner VMs.
  - **Circularity:** desired state is whole per deploy, so the VM running a worker must not be dropped by an app deploy.
  - **Belongs to:** plan `system-model` T14 (dogfooding).
