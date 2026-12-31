//! A container's resource use, sampled about once a second.

use bollard::models::{ContainerCpuStats, ContainerStatsResponse};
use bollard::query_parameters::StatsOptions;
use futures_util::StreamExt as _;
use tokio::sync::mpsc;

use crate::client::{Client, RequestError};

/// One sample, computed as `docker stats` computes its columns. Totals
/// (network, disk) count since the container started; the app turns two
/// samples into a rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatsSample {
    /// CPU use since the previous sample, where 100 is one whole core, so a
    /// busy container can go past 100. `None` for the first sample, which
    /// has nothing to compare with.
    pub cpu_percent: Option<f64>,
    /// The cores the container can use.
    pub cpus: u32,
    /// Memory in use, without the page cache the kernel can take back.
    pub memory_used: u64,
    /// The container's limit, or the host's memory when it has none.
    pub memory_limit: u64,
    pub network_received: u64,
    pub network_sent: u64,
    pub disk_read: u64,
    pub disk_written: u64,
    pub pids: Option<u64>,
}

impl StatsSample {
    pub fn memory_percent(&self) -> Option<f64> {
        (self.memory_limit > 0).then_some(self.memory_used as f64 / self.memory_limit as f64 * 100.)
    }

    fn from_response(stats: &ContainerStatsResponse) -> Self {
        let cpu = stats.cpu_stats.as_ref();
        let cpus = cpu.map(online_cpus).unwrap_or(1);
        let cpu_percent = match (cpu, stats.precpu_stats.as_ref()) {
            (Some(now), Some(before)) => cpu_percent(now, before, cpus),
            _ => None,
        };

        let memory = stats.memory_stats.as_ref();
        let usage = memory.and_then(|m| m.usage).unwrap_or_default();
        // cgroup v2 reports `inactive_file`, v1 `total_inactive_file`: page
        // cache the kernel can reclaim, which `docker stats` leaves out.
        let cache = memory
            .and_then(|m| m.stats.as_ref())
            .and_then(|s| {
                s.get("inactive_file")
                    .or_else(|| s.get("total_inactive_file"))
            })
            .copied()
            .unwrap_or_default();
        let memory_used = if cache < usage { usage - cache } else { usage };

        let (network_received, network_sent) =
            stats
                .networks
                .iter()
                .flatten()
                .fold((0, 0), |(rx, tx), (_, net)| {
                    (
                        rx + net.rx_bytes.unwrap_or_default(),
                        tx + net.tx_bytes.unwrap_or_default(),
                    )
                });

        let (disk_read, disk_written) = stats
            .blkio_stats
            .as_ref()
            .and_then(|io| io.io_service_bytes_recursive.as_ref())
            .into_iter()
            .flatten()
            .fold((0, 0), |(read, written), entry| {
                let value = entry.value.unwrap_or_default();
                match entry.op.as_deref().map(str::to_ascii_lowercase).as_deref() {
                    Some("read") => (read + value, written),
                    Some("write") => (read, written + value),
                    _ => (read, written),
                }
            });

        Self {
            cpu_percent,
            cpus,
            memory_used,
            memory_limit: memory.and_then(|m| m.limit).unwrap_or_default(),
            network_received,
            network_sent,
            disk_read,
            disk_written,
            pids: stats.pids_stats.as_ref().and_then(|p| p.current),
        }
    }
}

fn online_cpus(cpu: &ContainerCpuStats) -> u32 {
    cpu.online_cpus
        .filter(|n| *n > 0)
        .or_else(|| {
            let per_cpu = cpu.cpu_usage.as_ref()?.percpu_usage.as_ref()?;
            u32::try_from(per_cpu.len()).ok().filter(|n| *n > 0)
        })
        .unwrap_or(1)
}

/// The container's share of the CPU time that passed on the whole system,
/// times the cores, as `docker stats` does it.
fn cpu_percent(now: &ContainerCpuStats, before: &ContainerCpuStats, cpus: u32) -> Option<f64> {
    let total = |cpu: &ContainerCpuStats| cpu.cpu_usage.as_ref()?.total_usage;
    let container = total(now)?.checked_sub(total(before)?)?;
    let system = now
        .system_cpu_usage?
        .checked_sub(before.system_cpu_usage?)?;
    (system > 0).then(|| container as f64 / system as f64 * f64::from(cpus) * 100.)
}

/// What the engine's machine has for containers to share, as `docker info`
/// reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineResources {
    pub cpus: u32,
    /// Memory in bytes.
    pub memory: u64,
}

impl Client {
    /// The engine machine's CPUs and memory.
    pub async fn engine_resources(&self) -> Result<EngineResources, RequestError> {
        let info = self
            .request(async |engine| engine.docker.info().await)
            .await?;
        Ok(EngineResources {
            cpus: info
                .ncpu
                .and_then(|cpus| u32::try_from(cpus).ok())
                .unwrap_or(1)
                .max(1),
            memory: info
                .mem_total
                .and_then(|memory| u64::try_from(memory).ok())
                .unwrap_or_default(),
        })
    }

    /// Send a sample about every second, until the container stops, which
    /// ends Docker's stream, or `samples` is dropped.
    pub async fn follow_stats(
        &self,
        id: &str,
        samples: mpsc::Sender<StatsSample>,
    ) -> Result<(), RequestError> {
        let engine = self.engine().await?;
        let options = StatsOptions {
            stream: true,
            one_shot: false,
        };
        let mut stream = engine.docker.stats(id, Some(options));
        while let Some(stats) = stream.next().await {
            let stats = stats.map_err(|error| self.sort_error(&error))?;
            // A stopped container's samples are empty; its stream ends.
            if stats.read.is_none() && stats.cpu_stats.is_none() {
                continue;
            }
            if samples
                .send(StatsSample::from_response(&stats))
                .await
                .is_err()
            {
                break;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use bollard::models::{
        ContainerBlkioStatEntry, ContainerBlkioStats, ContainerCpuUsage, ContainerMemoryStats,
        ContainerNetworkStats, ContainerPidsStats,
    };

    use super::*;

    fn cpu(total: u64, system: u64) -> ContainerCpuStats {
        ContainerCpuStats {
            cpu_usage: Some(ContainerCpuUsage {
                total_usage: Some(total),
                ..Default::default()
            }),
            system_cpu_usage: Some(system),
            online_cpus: Some(4),
            ..Default::default()
        }
    }

    #[test]
    fn computes_a_sample_like_docker_stats() {
        let network = |rx, tx| ContainerNetworkStats {
            rx_bytes: Some(rx),
            tx_bytes: Some(tx),
            ..Default::default()
        };
        let io = |op: &str, value| ContainerBlkioStatEntry {
            op: Some(op.to_owned()),
            value: Some(value),
            ..Default::default()
        };
        let response = ContainerStatsResponse {
            // Half of one core's worth of the system's time, on 4 cores.
            cpu_stats: Some(cpu(1_500, 10_000)),
            precpu_stats: Some(cpu(1_000, 6_000)),
            memory_stats: Some(ContainerMemoryStats {
                usage: Some(300),
                limit: Some(1_000),
                stats: Some(HashMap::from([("inactive_file".to_owned(), 100)])),
                ..Default::default()
            }),
            networks: Some(HashMap::from([
                ("eth0".to_owned(), network(10, 20)),
                ("eth1".to_owned(), network(1, 2)),
            ])),
            blkio_stats: Some(ContainerBlkioStats {
                io_service_bytes_recursive: Some(vec![
                    io("Read", 5),
                    io("write", 7),
                    io("sync", 9),
                ]),
                ..Default::default()
            }),
            pids_stats: Some(ContainerPidsStats {
                current: Some(3),
                limit: None,
            }),
            ..Default::default()
        };

        let sample = StatsSample::from_response(&response);
        // 500 of 4000 ns of system time, times 4 cores: 50%.
        assert_eq!(sample.cpu_percent, Some(50.));
        assert_eq!(sample.cpus, 4);
        assert_eq!(sample.memory_used, 200);
        assert_eq!(sample.memory_percent(), Some(20.));
        assert_eq!((sample.network_received, sample.network_sent), (11, 22));
        assert_eq!((sample.disk_read, sample.disk_written), (5, 7));
        assert_eq!(sample.pids, Some(3));
    }

    #[test]
    fn the_first_sample_has_no_cpu_figure() {
        let response = ContainerStatsResponse {
            cpu_stats: Some(cpu(1_500, 10_000)),
            precpu_stats: Some(ContainerCpuStats::default()),
            ..Default::default()
        };
        assert_eq!(StatsSample::from_response(&response).cpu_percent, None);
    }

    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn reports_the_engine_resources() {
        let resources = Client::new()
            .engine_resources()
            .await
            .expect("engine resources");
        assert!(resources.cpus >= 1);
        assert!(resources.memory > 0);
    }

    /// Needs a running engine.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn a_running_container_reports_stats() {
        use crate::testing;

        let engine = testing::engine().await;
        let id = testing::running(&engine, "trap 'exit 0' TERM; sleep 300 & wait").await;
        let client = Client::new();

        let result = async {
            let (sender, mut receiver) = mpsc::channel(4);
            let follow = client.follow_stats(&id, sender);
            let read = async {
                let first = receiver.recv().await;
                let second = receiver.recv().await;
                (first, second)
            };
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                tokio::select! {
                    samples = read => samples,
                    result = follow => panic!("the stats ended: {result:?}"),
                }
            })
            .await
            .expect("two samples")
        }
        .await;

        testing::remove(&engine, &id).await;
        let (first, second) = result;
        let second = second.expect("a second sample");
        assert!(first.is_some());
        assert!(second.memory_used > 0);
        assert!(second.memory_limit > 0);
        assert!(second.cpu_percent.is_some(), "{second:?}");
        assert!(second.pids.is_some_and(|pids| pids >= 1));
    }
}
