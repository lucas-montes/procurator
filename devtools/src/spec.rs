//! Encoding a VM for the worker: a `VmSpec(ch.VmConfig)`, the same layout the
//! control plane's `embedded.rs` writes (copied here until both move into
//! `commands`). `create` may leave the id blank (the worker picks one);
//! `publish` needs one.

use std::path::Path;

use commands::{ch_capnp::vm_config, common_capnp::vm_spec};
use serde::Deserialize;

use crate::error::Error;

/// The boot files of one VM image, as store paths: the T10 image directory
/// (`kernel`, `initrd`, `rootfs.img` symlinks, and `cmdline`).
#[derive(Debug)]
pub struct Image {
    kernel: String,
    initramfs: String,
    cmdline: String,
    disk: String,
}

impl Image {
    /// Reads the image directory `dir`.
    ///
    /// # Errors
    ///
    /// When a file is missing or the command line is empty.
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let cmdline = std::fs::read_to_string(dir.join("cmdline")).map_err(|err| {
            Error::Input(format!(
                "image {}: cannot read cmdline: {err}. Is it a `vm-image` output?",
                dir.display()
            ))
        })?;
        let cmdline = cmdline.trim().to_owned();
        if cmdline.is_empty() {
            return Err(Error::Input(format!(
                "image {}: empty cmdline",
                dir.display()
            )));
        }
        Ok(Self {
            kernel: store_path(dir, "kernel")?,
            initramfs: store_path(dir, "initrd")?,
            disk: store_path(dir, "rootfs.img")?,
            cmdline,
        })
    }

    /// The store paths the image names, for `nix copy`.
    pub fn store_paths(&self) -> [&str; 3] {
        [&self.kernel, &self.initramfs, &self.disk]
    }
}

/// Resolves a symlink in the image directory to its store path.
fn store_path(dir: &Path, name: &str) -> Result<String, Error> {
    let path = std::fs::canonicalize(dir.join(name))
        .map_err(|err| Error::Input(format!("image {}: {name}: {err}", dir.display())))?;
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Input(format!("{}: path is not utf-8", path.display())))
}

/// An ingress route, as the spec file writes it.
#[derive(Debug, Deserialize)]
pub struct RouteSpec {
    host: String,
    service: String,
    port: u16,
}

#[cfg(test)]
impl RouteSpec {
    fn for_test(host: &str, service: &str, port: u16) -> Self {
        Self {
            host: host.to_owned(),
            service: service.to_owned(),
            port,
        }
    }
}

/// One VM to encode.
pub struct VmInput<'a> {
    id: &'a str,
    worker: &'a str,
    image: &'a Image,
    cpus: u32,
    memory_bytes: u64,
    routes: &'a [RouteSpec],
}

impl<'a> VmInput<'a> {
    /// One VM: `id` may be blank (`create`), `worker` may be blank too.
    #[must_use]
    pub fn new(
        id: &'a str,
        worker: &'a str,
        image: &'a Image,
        cpus: u32,
        memory_bytes: u64,
        routes: &'a [RouteSpec],
    ) -> Self {
        Self {
            id,
            worker,
            image,
            cpus,
            memory_bytes,
            routes,
        }
    }
}

/// Fills a `VmSpec` builder for `vm`.
///
/// # Errors
///
/// When there are more routes than a list can hold.
pub fn fill(
    mut spec: vm_spec::Builder<'_, vm_config::Owned>,
    vm: &VmInput<'_>,
) -> Result<(), Error> {
    spec.set_id(vm.id);
    spec.set_target_worker(vm.worker);

    let route_count = u32::try_from(vm.routes.len())
        .map_err(|_| Error::Input(String::from("too many routes")))?;
    let mut routes = spec.reborrow().init_routes(route_count);
    for (index, route) in vm.routes.iter().enumerate() {
        let index = u32::try_from(index).unwrap_or(u32::MAX);
        let mut slot = routes.reborrow().get(index);
        slot.set_host(&route.host);
        slot.set_service(&route.service);
        slot.set_port(route.port);
    }

    let mut config = spec.init_spec();
    {
        let mut payload = config.reborrow().init_payload();
        payload.set_kernel(&vm.image.kernel);
        payload.set_cmdline(&vm.image.cmdline);
        payload.set_initramfs(&vm.image.initramfs);
    }
    {
        let mut cpus = config.reborrow().init_cpus();
        cpus.set_boot_vcpus(vm.cpus);
        cpus.set_max_vcpus(vm.cpus);
    }
    config.reborrow().init_memory().set_size(vm.memory_bytes);
    {
        let mut disk = config.reborrow().init_disks(1).get(0);
        disk.set_path(&vm.image.disk);
        disk.set_image_type("raw");
    }
    config.reborrow().init_console().set_mode("Off");
    config.reborrow().init_serial().set_mode("Off");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Image, RouteSpec, VmInput, fill};
    use commands::{ch_capnp::vm_config, common_capnp::vm_spec};

    fn image_dir(cmdline: &str) -> tempfile_dir::Dir {
        let dir = tempfile_dir::Dir::new();
        std::fs::write(dir.path().join("cmdline"), cmdline).expect("write cmdline");
        for name in ["kernel", "initrd", "rootfs.img"] {
            let target = dir.path().join(format!("{name}.target"));
            std::fs::write(&target, name).expect("write target");
            std::os::unix::fs::symlink(&target, dir.path().join(name)).expect("symlink");
        }
        dir
    }

    #[test]
    fn loads_an_image_directory_and_trims_the_cmdline() {
        let dir = image_dir("root=/dev/vda init=/nix/store/x/init\n");
        let image = Image::load(dir.path()).expect("image must load");
        let [kernel, initrd, disk] = image.store_paths();
        assert!(kernel.ends_with("kernel.target"));
        assert!(initrd.ends_with("initrd.target"));
        assert!(disk.ends_with("rootfs.img.target"));
    }

    #[test]
    fn rejects_an_empty_cmdline() {
        let dir = image_dir("  \n");
        assert!(Image::load(dir.path()).is_err());
    }

    #[test]
    fn encodes_a_vm_spec_that_reads_back() {
        let dir = image_dir("root=/dev/vda");
        let image = Image::load(dir.path()).expect("image must load");
        let routes = [RouteSpec::for_test(
            "hello.dev.python-server",
            "hello",
            8000,
        )];
        let vm = VmInput::new("hello-a", "worker-1", &image, 2, 512 << 20, &routes);

        let mut message = capnp::message::Builder::new_default();
        fill(
            message.init_root::<vm_spec::Builder<'_, vm_config::Owned>>(),
            &vm,
        )
        .expect("fill must succeed");
        let mut bytes = Vec::new();
        capnp::serialize::write_message(&mut bytes, &message).expect("write");

        let reader = capnp::serialize::read_message(
            &mut bytes.as_slice(),
            capnp::message::ReaderOptions::default(),
        )
        .expect("read");
        let root = reader
            .get_root::<vm_spec::Reader<'_, vm_config::Owned>>()
            .expect("root");
        assert_eq!(root.get_id().unwrap().to_str().unwrap(), "hello-a");
        assert_eq!(
            root.get_target_worker().unwrap().to_str().unwrap(),
            "worker-1"
        );
        let route = root.get_routes().unwrap().get(0);
        assert_eq!(route.get_port(), 8000);
        let config = root.get_spec().unwrap();
        assert_eq!(config.get_cpus().unwrap().get_boot_vcpus(), 2);
        assert_eq!(config.get_memory().unwrap().get_size(), 512 << 20);
        let disk = config.get_disks().unwrap().get(0);
        assert_eq!(disk.get_image_type().unwrap().to_str().unwrap(), "raw");
        assert!(
            disk.get_path()
                .unwrap()
                .to_str()
                .unwrap()
                .ends_with("rootfs.img.target")
        );
    }

    /// A temporary directory, removed on drop (no extra crate).
    mod tempfile_dir {
        use std::path::{Path, PathBuf};

        pub struct Dir(PathBuf);

        impl Dir {
            pub fn new() -> Self {
                let unique = format!(
                    "pcr-test-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_nanos())
                );
                let path = std::env::temp_dir().join(unique);
                std::fs::create_dir_all(&path).expect("temp dir");
                Self(path)
            }

            pub fn path(&self) -> &Path {
                &self.0
            }
        }

        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
}
