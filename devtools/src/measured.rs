//! What a VM status row carries beyond its state: each service's unit and
//! health, the VM's TAP and its startup timings. `worker list` and
//! `cp status` print the same tables.

use commands::common_capnp::{UnitState, vm_status};

use crate::error::Error;
use crate::output::Table;
use crate::rpc;

/// Prints the services, network and startup tables of `vms`.
pub fn print(
    vms: capnp::struct_list::Reader<'_, vm_status::Owned>,
    json: bool,
) -> Result<(), Error> {
    let mut services = Table::new(&[
        "vm",
        "service",
        "state",
        "health",
        "first_pass_ms",
        "generation",
        "revision",
        "cpu_ms",
        "memory",
        "memory_peak",
        "io_read",
        "io_write",
        "ip_in",
        "ip_out",
        "tasks",
        "restarts",
        "result",
        "exit",
        "oom_kills",
        "app_metrics_bytes",
    ]);
    let mut network = Table::new(&[
        "vm",
        "rx_bytes",
        "rx_packets",
        "rx_dropped",
        "rx_errors",
        "tx_bytes",
        "tx_packets",
        "tx_dropped",
        "tx_errors",
        "download_ms",
        "fetched_paths",
        "boot_ms",
        "ready_ms",
    ]);
    for vm in vms {
        let id = rpc::text(vm.get_id()?)?;
        let health = vm.get_health()?;
        for service in vm.get_services()? {
            services.row(service_row(&id, service, health)?);
        }
        let tap = vm.get_tap()?;
        let startup = vm.get_startup()?;
        network.row(vec![
            id,
            tap.get_rx_bytes().to_string(),
            tap.get_rx_packets().to_string(),
            tap.get_rx_dropped().to_string(),
            tap.get_rx_errors().to_string(),
            tap.get_tx_bytes().to_string(),
            tap.get_tx_packets().to_string(),
            tap.get_tx_dropped().to_string(),
            tap.get_tx_errors().to_string(),
            startup.get_download_ms().to_string(),
            startup.get_fetched_paths().to_string(),
            startup.get_boot_ms().to_string(),
            startup.get_ready_ms().to_string(),
        ]);
    }
    services.print(json)?;
    network.print(json)
}

/// One service of VM `id`, with its health check from `health`.
fn service_row(
    id: &str,
    service: commands::common_capnp::service_sample::Reader<'_>,
    health: capnp::struct_list::Reader<'_, commands::common_capnp::service_health::Owned>,
) -> Result<Vec<String>, Error> {
    let name = rpc::text(service.get_name()?)?;
    let mut status = String::from("-");
    let mut first_pass = String::from("-");
    for check in health {
        if check.get_service()? == name.as_str() {
            status = format!(
                "{} ({} failed)",
                rpc::text(check.get_status()?)?,
                check.get_failures()
            );
            first_pass = check.get_first_pass_ms().to_string();
        }
    }
    Ok(vec![
        String::from(id),
        name,
        match service.get_state() {
            Ok(UnitState::Active) => String::from("active"),
            Ok(UnitState::Failed) => String::from("failed"),
            _ => String::from("inactive"),
        },
        status,
        first_pass,
        service.get_generation().to_string(),
        rpc::text(service.get_revision()?)?,
        (service.get_cpu_ns() / 1_000_000).to_string(),
        service.get_memory_bytes().to_string(),
        service.get_memory_peak().to_string(),
        service.get_io_read_bytes().to_string(),
        service.get_io_write_bytes().to_string(),
        format!(
            "{}B/{}p",
            service.get_ip_ingress_bytes(),
            service.get_ip_ingress_packets()
        ),
        format!(
            "{}B/{}p",
            service.get_ip_egress_bytes(),
            service.get_ip_egress_packets()
        ),
        service.get_tasks().to_string(),
        service.get_restarts().to_string(),
        rpc::text(service.get_result()?)?,
        service.get_exit_status().to_string(),
        service.get_oom_kills().to_string(),
        service.get_app_metrics()?.len().to_string(),
    ])
}
