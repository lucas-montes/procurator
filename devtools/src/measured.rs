//! What a VM status row carries beyond its state: each service's unit and
//! health, the VM's TAP and its startup timings. `worker list` and
//! `cp status` add the same tables to their report.

use commands::common_capnp::{UnitState, service_health, service_sample, vm_status};

use crate::error::Error;
use crate::output::{Cell, Report, Table, Tone};
use crate::rpc;

/// Adds the services, and the network and startup, tables of `vms`.
pub fn add<'a>(
    report: &mut Report<'a>,
    vms: capnp::struct_list::Reader<'a, vm_status::Owned>,
) -> Result<(), Error> {
    let mut services = Table::titled(
        "services",
        &[
            "vm",
            "service",
            "state",
            "health",
            "health_failures",
            "first_pass_ms",
            "restarts",
            "result",
            "exit",
            "cpu_ms",
            "memory_bytes",
            "memory_peak_bytes",
            "io_read_bytes",
            "io_write_bytes",
            "ip_in_bytes",
            "ip_out_bytes",
            "ip_in_packets",
            "ip_out_packets",
            "tasks",
            "oom_kills",
            "generation",
            "revision",
            "app_metrics_bytes",
        ],
    )
    .detail(&[
        "health_failures",
        "first_pass_ms",
        "exit",
        "memory_peak_bytes",
        "io_read_bytes",
        "io_write_bytes",
        "ip_in_packets",
        "ip_out_packets",
        "tasks",
        "generation",
        "revision",
        "app_metrics_bytes",
    ]);
    let mut network = Table::titled(
        "network_and_startup",
        &[
            "vm",
            "rx_bytes",
            "tx_bytes",
            "rx_packets",
            "tx_packets",
            "rx_dropped",
            "tx_dropped",
            "rx_errors",
            "tx_errors",
            "download_ms",
            "fetched_paths",
            "boot_ms",
            "ready_ms",
        ],
    )
    .detail(&["rx_packets", "tx_packets"]);
    for vm in vms {
        let id = rpc::str(vm.get_id()?)?;
        let health = vm.get_health()?;
        for service in vm.get_services()? {
            services.row(service_row(id, service, health)?);
        }
        let tap = vm.get_tap()?;
        let startup = vm.get_startup()?;
        network.row(vec![
            Cell::from(id),
            Cell::Bytes(tap.get_rx_bytes()),
            Cell::Bytes(tap.get_tx_bytes()),
            Cell::Count(tap.get_rx_packets()),
            Cell::Count(tap.get_tx_packets()),
            Cell::Count(tap.get_rx_dropped()),
            Cell::Count(tap.get_tx_dropped()),
            Cell::Count(tap.get_rx_errors()),
            Cell::Count(tap.get_tx_errors()),
            Cell::millis_or_missing(startup.get_download_ms()),
            Cell::Count(startup.get_fetched_paths().into()),
            Cell::millis_or_missing(startup.get_boot_ms()),
            Cell::millis_or_missing(startup.get_ready_ms()),
        ]);
    }
    report.table(services);
    report.table(network);
    Ok(())
}

/// One service of VM `id`, with its health check from `health`.
fn service_row<'a>(
    id: &'a str,
    service: service_sample::Reader<'a>,
    health: capnp::struct_list::Reader<'a, service_health::Owned>,
) -> Result<Vec<Cell<'a>>, Error> {
    let name = rpc::str(service.get_name()?)?;
    let mut status = Cell::Missing;
    let mut failures = Cell::Missing;
    let mut first_pass = Cell::Missing;
    for check in health {
        if check.get_service()? == name {
            let text = rpc::str(check.get_status()?)?;
            let tone = match text {
                "passing" => Tone::Good,
                "failing" => Tone::Bad,
                _ => Tone::Warn,
            };
            status = Cell::State(text.into(), tone);
            failures = Cell::Count(check.get_failures().into());
            first_pass = Cell::millis_or_missing(check.get_first_pass_ms());
        }
    }
    let state = match service.get_state() {
        Ok(UnitState::Active) => Cell::State("active".into(), Tone::Good),
        Ok(UnitState::Failed) => Cell::State("failed".into(), Tone::Bad),
        _ => Cell::State("inactive".into(), Tone::Warn),
    };
    let result = rpc::str(service.get_result()?)?;
    let result_tone = match result {
        "success" | "" => Tone::Plain,
        _ => Tone::Bad,
    };
    Ok(vec![
        Cell::from(id),
        Cell::from(name),
        state,
        status,
        failures,
        first_pass,
        Cell::Problems(service.get_restarts().into(), Tone::Warn),
        Cell::State(result.into(), result_tone),
        Cell::Int(service.get_exit_status().into()),
        Cell::Millis(service.get_cpu_ns() / 1_000_000),
        Cell::Bytes(service.get_memory_bytes()),
        Cell::Bytes(service.get_memory_peak()),
        Cell::Bytes(service.get_io_read_bytes()),
        Cell::Bytes(service.get_io_write_bytes()),
        Cell::Bytes(service.get_ip_ingress_bytes()),
        Cell::Bytes(service.get_ip_egress_bytes()),
        Cell::Count(service.get_ip_ingress_packets()),
        Cell::Count(service.get_ip_egress_packets()),
        Cell::Count(service.get_tasks()),
        Cell::Problems(service.get_oom_kills().into(), Tone::Bad),
        Cell::Count(service.get_generation()),
        Cell::Revision(rpc::str(service.get_revision()?)?),
        Cell::Count(u64::try_from(service.get_app_metrics()?.len()).unwrap_or(u64::MAX)),
    ])
}

/// How a VM's status reads.
pub fn vm_tone(status: &str) -> Tone {
    match status {
        "running" => Tone::Good,
        "failed" => Tone::Bad,
        _ => Tone::Warn,
    }
}
