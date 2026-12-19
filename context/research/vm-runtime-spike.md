# VM runtime: feasibility spike and boot time

Evidence behind schema 3's runtime (`../decisions/deployment-schema-v3.md`): a generic base VM booted from the host store, services as systemd units driven over D-Bus through vsock, live resize. The spike ran on 2026-12-15; the boot-time work on 2026-12-19. Current runtime: `../worker/runtime.md`; base image: `nix/lib/baseImage.nix`.

## Spike (2026-12-15)
On luctop, as the user (`kvm` group, no root):
- **Setup:**
  - cloud-hypervisor 55.0, virtiofsd 1.14.0; guest systemd 262.2, kernel 6.18.66 (procurator's nixpkgs);
  - the guest is `base.nix` + `kernel-modules.nix` with root on tmpfs and `/nix/store` from virtiofs (`neededForBoot`, ro), `nix.enable = false`, and `procurator-netcfg` off;
  - the client was `busctl --address=unixexec:…` through a CONNECT-handshake relay, not zbus (the worker now uses zbus over the same stream);
  - the spike files were in the scratchpad and are not kept.

| # | Finding | Evidence |
|---|---|---|
| S1 | virtiofs store share + `memory shared=on` + virtio-mem + CPU hotplug work together. Guest boots from the host store | CH `--memory size=512M,shared=on,hotplug_method=virtio-mem,hotplug_size=1536M --cpus boot=1,max=4 --fs tag=store,…`; virtiofsd `--readonly --sandbox=namespace --cache=auto` as non-root |
| S2 | Live **grow and shrink** both work and the guest onlines the new resources. Shrink doesn't need a replace: with `memhp_default_state=online_movable`, virtio-mem unplugs | guest `nproc`/`MemTotal`: 1 / 466508 kB → `resize --cpus 3 --memory 1536M` (33 ms call) → 3 / 1515084 kB → `resize --cpus 2 --memory 1024M` → 2 / 990796 kB. CPU onlining needs the udev rule `SUBSYSTEM=="cpu", ACTION=="add", ATTR{online}="1"` |
| S3 | A running service is untouched by resizes | `hello.service` stayed `active` with the same `ActiveEnterTimestamp` through both resizes |
| S4 | Host → guest systemd over vsock works with **no guest code**: a socket unit `ListenStream=vsock::5000`, `Accept=yes`, running `systemd-stdio-bridge` | host: connect to CH's vsock socket, send `CONNECT 5000\n`, drop the `OK <n>` line, then D-Bus. `Version` = `262.2`, `SystemState` = `running` |
| S5 | Transient unit + credential + reload by signal work | `StartTransientUnit` with `ExecStart` and `SetCredential token=s3cret`, then `KillUnit main SIGHUP`. Journal: `started, secret=s3cret` and `reloaded, secret=s3cret` |
| S6 | A store path built on the host **after** boot is visible in the guest at once | the rebuilt service script ran without touching the VM: the code-change path |
| S7 | Unit-change signals reach the host | `busctl monitor` over the bridge: `UnitNew`, `JobRemoved`, 10 `PropertiesChanged` for `hello.service` |
| S8 | Per-unit accounting over D-Bus: `CPUUsageNSec`, `MemoryCurrent`/`Peak`/`Available`, `IP{In,E}gress{Bytes,Packets}`, `IO{Read,Write}{Bytes,Operations}`, `TasksCurrent`, `NRestarts`, `OOMKills`, `ManagedOOMKills`, `Result`, `ExecMainStatus`. **Pressure (PSI) is not on D-Bus** | `introspect` of `org.freedesktop.systemd1.Service`. IO is 0 without `DefaultIOAccounting` |
| S9 | `sd_notify` over vsock works: kernel cmdline `systemd.set_credential=vmm.notify_socket:vsock-stream:2:5001`, and the host listens on `<vsock socket>_5001`. It sends `READY=1` and target changes (`X_SYSTEMD_UNIT_ACTIVE=…`), but not service units | `READY=1` received |

**Costs and issues found:**
- **Boot to `READY=1` is about 11.0 s** (3 runs: 11016, 10987, 11069 ms): kernel 0.9 s, initrd 4.4 s, userspace 6.8 s.
  - Slowest units: `firewall.service` 3.5 s, `initrd-switch-root` 2.0 s, `suid-sgid-wrappers` 1.8 s, `systemd-journal-catalog-update` 1.5 s. The device units (`dmi-id` 8.1 s, `module-fuse` 7.2 s) are device waits.
  - The base image was trimmed for it (below).
- **Memory per VM on the host:** cloud-hypervisor RSS about 262 MiB (512 MiB guest, shared memory), plus two virtiofsd processes (about 3 MiB and 77 MiB).
- **The whole host store is visible in every guest** (read-only). Secrets must never be in the store, which the design already requires.
- **Whoever can open a VM's vsock socket controls its systemd as root.** The worker keeps the socket owned by itself, mode 0600.
- **Per-service pressure** isn't available without guest code, so it isn't collected. Per-VM pressure (the host cgroup) stays.

## Boot time (2026-12-19)
From 11 s to about 3 s, measured on luctop with the spike's setup (512 MiB, launch to `READY=1` on the host's vsock).
- `systemd.tty.{term,rows,columns}` for the console and `ttyS0`: systemd otherwise queried the serial console and waited about 0.7 s for an answer at each of its two starts;
- no resolvconf, timesyncd, nscd, gettys, lastlog2 import, vconsole, kernel debug/tracing/config/fuse/hugepage mounts, TPM2 or LVM;
- an uncompressed initrd;
- virtiofsd `--cache=always` on the worker side (about 0.4 s against `auto`).

**Evidence:**
- `nix build .#base-image` and `nix flake check` pass;
- 2 vCPUs: 2972, 2989, 3026, 3039, 3043, 3382 ms; systemd reports 3.02 s;
- 1 vCPU: 3127, 3129, 3165 ms, or about 4.1 s when two 1 s stalls hit the initrd (before `/sysroot` and before `/sysroot/nix/store` mount), about half the boots;
- over vsock 5000 with `busctl`: `Version` = `262.2`; a transient unit ran `test -e` on a store path built on the host after boot (`success`, status 0), and on a missing path (`exit-code`, 1);
- `SystemState` = `degraded` only because `procurator-netcfg` fails without the worker's `procurator.ip=`;
- `lib.<system>.service` evaluates to the schema's entry and refuses `${config}` without `settings`.

**Open:** with 1 vCPU, about half the boots stall 1 s twice in the initrd (before `/sysroot` and before `/sysroot/nix/store` mount), about 4.1 s in all; not explained yet (debug logging changes the timing).
