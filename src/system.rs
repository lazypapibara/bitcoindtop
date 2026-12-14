//! The host: CPU, memory, swap, load, frequency, temperature, uptime, and the free space and
//! traffic of the data directory's disk, read from `/proc` and `/sys`
//! on Linux. While the Node screen is open, also the mounted disks and the busiest processes.
//!
//! The parsers are plain functions of the files' text, tested on samples and fuzzed, so they
//! run anywhere. Reading the files is Linux only: elsewhere [`Reader::sample`] gives nothing and
//! the system panel stays hidden. Every file is read with a size limit
//! ([`crate::limits::PROC_FILE_BYTES`]); a file that is missing or doesn't parse just leaves its value
//! out, so a row disappears rather than showing something wrong.

use std::collections::HashMap;
use std::path::PathBuf;

/// The most CPU cores read from `/proc/stat`; more are left out of the per-core figures.
pub const MAX_CORES: usize = 256;

/// Time a CPU spent busy and idle, in clock ticks since boot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ticks {
    /// Ticks running anything: user, nice, system, interrupts, steal.
    pub busy: u64,
    /// Ticks idle or waiting for I/O.
    pub idle: u64,
}

impl Ticks {
    /// The share of the time between `earlier` and `self` spent busy, from 0 to 1; `None` if no time
    /// passed or the counters went backwards.
    pub fn usage_since(self, earlier: Self) -> Option<f64> {
        let busy = self.busy.checked_sub(earlier.busy)?;
        let idle = self.idle.checked_sub(earlier.idle)?;
        let total = busy.checked_add(idle).filter(|&t| t > 0)?;
        Some(ratio(busy, total))
    }
}

/// `part / whole` as a float.
fn ratio(part: u64, whole: u64) -> f64 {
    part as f64 / whole.max(1) as f64
}

/// The CPU line of `/proc/stat`: the total and each core.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuTicks {
    /// All cores together.
    pub total: Ticks,
    /// Each core, in order, at most [`MAX_CORES`].
    pub cores: Vec<Ticks>,
}

/// Reads the `cpu` lines of `/proc/stat`.
pub fn parse_stat(text: &str) -> Option<CpuTicks> {
    let mut total = None;
    let mut cores = Vec::new();
    for line in text.lines() {
        let mut fields = line.split_ascii_whitespace();
        let Some(name) = fields.next() else { continue };
        if !name.starts_with("cpu") {
            continue;
        }
        let values: Vec<u64> = fields.map_while(|f| f.parse().ok()).collect();
        // user nice system idle iowait irq softirq steal guest guest_nice; guest time is already
        // counted in user and nice.
        let get = |i: usize| values.get(i).copied().unwrap_or(0);
        if values.len() < 4 {
            continue;
        }
        let busy = [0, 1, 2, 5, 6, 7].iter().fold(0_u64, |sum, &i| sum.saturating_add(get(i)));
        let ticks = Ticks { busy, idle: get(3).saturating_add(get(4)) };
        if name == "cpu" {
            total = Some(ticks);
        } else if cores.len() < MAX_CORES {
            cores.push(ticks);
        }
    }
    total.map(|total| CpuTicks { total, cores })
}

/// Memory and swap, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// All the RAM.
    pub total: u64,
    /// What programs can still use without swapping (`MemAvailable`).
    pub available: u64,
    /// Not used at all (`MemFree`).
    pub free: u64,
    /// The page cache (`Cached`).
    pub cached: u64,
    /// All the swap; 0 without swap.
    pub swap_total: u64,
    /// Swap not in use.
    pub swap_free: u64,
}

/// Reads `/proc/meminfo`; `None` without `MemTotal` and `MemAvailable`.
pub fn parse_meminfo(text: &str) -> Option<Memory> {
    let mut memory = Memory::default();
    let (mut total, mut available) = (false, false);
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else { continue };
        let mut words = rest.split_ascii_whitespace();
        let Some(Ok(value)) = words.next().map(str::parse::<u64>) else { continue };
        let bytes = if words.next() == Some("kB") { value.saturating_mul(1024) } else { value };
        match key {
            "MemTotal" => (memory.total, total) = (bytes, true),
            "MemAvailable" => (memory.available, available) = (bytes, true),
            "MemFree" => memory.free = bytes,
            "Cached" => memory.cached = bytes,
            "SwapTotal" => memory.swap_total = bytes,
            "SwapFree" => memory.swap_free = bytes,
            _ => {}
        }
    }
    (total && available).then_some(memory)
}

/// Reads the three load averages of `/proc/loadavg`.
pub fn parse_loadavg(text: &str) -> Option<[f64; 3]> {
    let mut fields =
        text.split_ascii_whitespace().map(|f| f.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0));
    Some([fields.next()??, fields.next()??, fields.next()??])
}

/// Reads the seconds since boot from `/proc/uptime`.
pub fn parse_uptime(text: &str) -> Option<u64> {
    let seconds = text.split_ascii_whitespace().next()?.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)?;
    // In range: checked above, and `as` saturates at u64::MAX.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "checked finite and positive")]
    let whole = seconds as u64;
    Some(whole)
}

/// Reads the sectors read and written from a block device's `stat` file in `/sys` (the kernel's
/// `Documentation/block/stat.rst`: the third and seventh fields, in 512-byte sectors whatever the
/// disk's own).
pub fn parse_block_stat(text: &str) -> Option<(u64, u64)> {
    let fields: Vec<&str> = text.split_ascii_whitespace().take(7).collect();
    let field = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some((field(2)?, field(6)?))
}

/// The bytes of a sector in a block device's `stat` file.
#[cfg(target_os = "linux")]
const SECTOR_BYTES: f64 = 512.0;

/// Reads `/proc/self/mountinfo` (the kernel's `Documentation/filesystems/proc.rst`): the mount
/// points of block devices, each device once, at its first mount of its root, at most
/// [`crate::limits::MOUNTS_SHOWN`]. Loop devices, such as snaps, are left out, and so are bind mounts
/// of a directory.
pub fn parse_mountinfo(text: &str) -> Vec<String> {
    let mut devices: Vec<&str> = Vec::new();
    let mut points = Vec::new();
    for line in text.lines() {
        if points.len() == crate::limits::MOUNTS_SHOWN {
            break;
        }
        let Some((mount, filesystem)) = line.split_once(" - ") else { continue };
        let fields: Vec<&str> = mount.split(' ').take(5).collect();
        let (Some(&device), Some(&root), Some(&point)) = (fields.get(2), fields.get(3), fields.get(4)) else {
            continue;
        };
        let source = filesystem.split(' ').nth(1).unwrap_or_default();
        if root != "/" || !source.starts_with("/dev/") || source.starts_with("/dev/loop") || devices.contains(&device) {
            continue;
        }
        devices.push(device);
        points.push(unescape(point));
    }
    points
}

/// A path from `mountinfo`, where the kernel writes a space, tab, newline and backslash as `\040`,
/// `\011`, `\012` and `\134`.
fn unescape(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut rest = path;
    while let Some(at) = rest.find('\\') {
        out.push_str(rest.get(..at).unwrap_or_default());
        let code = rest.get(at + 1..at + 4).and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match code {
            Some(byte) if byte.is_ascii() => {
                out.push(char::from(byte));
                rest = rest.get(at + 4..).unwrap_or_default();
            }
            _ => {
                out.push('\\');
                rest = rest.get(at + 1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
    out
}

/// A mounted disk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mount {
    /// Where it is mounted.
    pub point: String,
    /// Bytes free for ordinary users.
    pub free: u64,
    /// Its size in bytes.
    pub total: u64,
}

/// One process, as `/proc/<pid>/stat` gives it (the kernel's `proc_pid_stat(5)`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessStat {
    /// Its id.
    pub pid: u32,
    /// Its name, at most 16 bytes as the kernel keeps it.
    pub name: String,
    /// Its threads.
    pub threads: u64,
    /// Clock ticks it has run, in user and kernel mode.
    pub ticks: u64,
    /// When it started, in clock ticks since boot: with the id, it tells a process from a later one
    /// given the same id.
    pub start: u64,
    /// Pages of memory it holds (resident set).
    pub pages: u64,
}

/// Reads `/proc/<pid>/stat`. The name sits in parentheses and may hold spaces and parentheses itself,
/// so the fields after it are counted from the last `)`.
pub fn parse_process_stat(text: &str) -> Option<ProcessStat> {
    let (head, tail) = text.rsplit_once(')')?;
    let (pid, name) = head.split_once(" (")?;
    let fields: Vec<&str> = tail.split_ascii_whitespace().take(22).collect();
    // The fields after the name, the state first: utime is the 14th field of the line, so the 12th here.
    let field = |n: usize| fields.get(n - 3)?.parse::<u64>().ok();
    let name: String = name.chars().take(16).collect();
    Some(ProcessStat {
        pid: pid.trim().parse().ok()?,
        name,
        threads: field(20)?,
        ticks: field(14)?.saturating_add(field(15)?),
        start: field(22)?,
        pages: field(24)?,
    })
}

/// The bytes of a `/proc/<pid>/cmdline` read: enough for a program name of
/// [`crate::limits::COMMAND_BYTES`] and the separator after it, which shows where it ends.
#[cfg(target_os = "linux")]
const COMMAND_LINE_BYTES: u64 = crate::limits::COMMAND_BYTES as u64 + 1;

/// The program of a `/proc/<pid>/cmdline`: its first argument, up to the first space, at most
/// [`crate::limits::COMMAND_BYTES`]. The other arguments are never kept: they may hold passwords, and
/// a program that rewrites its title puts them after a space. `None` for an empty one, such as a
/// kernel thread's.
pub fn parse_cmdline(bytes: &[u8]) -> Option<String> {
    // Cut at the first NUL or ASCII space before anything is converted, so a copy made to replace
    // invalid UTF-8, which nothing wipes, holds the program's name and none of what follows it.
    let first = bytes.split(|&b| b == 0 || b.is_ascii_whitespace()).next()?;
    let text = String::from_utf8_lossy(first);
    let program = text.split(char::is_whitespace).next().unwrap_or_default();
    let end = program.floor_char_boundary(crate::limits::COMMAND_BYTES);
    let program = program.get(..end).unwrap_or_default();
    (!program.is_empty()).then(|| program.to_owned())
}

/// A process of the Node screen's list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    /// Its id.
    pub pid: u32,
    /// Its program as started, or its name in brackets where that can't be read.
    pub command: String,
    /// Its threads.
    pub threads: u64,
    /// Its share of the whole CPU since the previous reading, 0 to 1; absent on the first.
    pub cpu: Option<f64>,
    /// Bytes of memory it holds.
    pub memory: u64,
}

/// Reads a file holding one whole number, such as a frequency in kHz or a temperature in
/// thousandths of a degree.
pub fn parse_number(text: &str) -> Option<i64> {
    text.trim().parse().ok()
}

/// One reading of the host.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sample {
    /// When it was read, seconds on the session clock ([`crate::time::session`]); set by the
    /// reader's thread.
    pub at: f64,
    /// CPU usage since the previous reading, 0 to 1, and each core's; absent on the first reading.
    pub cpu: Option<(f64, Vec<f64>)>,
    /// Memory and swap.
    pub memory: Option<Memory>,
    /// Load averages over 1, 5 and 15 minutes.
    pub load: Option<[f64; 3]>,
    /// The CPU's current and maximum frequency, in MHz.
    pub frequency: Option<(u64, u64)>,
    /// How many cores `/proc/stat` lists.
    pub cores: usize,
    /// The CPU temperature in °C.
    pub temperature: Option<f64>,
    /// Free and total bytes of the disk holding the node's data directory.
    pub disk: Option<(u64, u64)>,
    /// Seconds since the host booted.
    pub uptime: Option<u64>,
    /// Bytes per second read from and written to the data directory's disk since the previous
    /// reading; absent on the first.
    pub disk_io: Option<(f64, f64)>,
    /// The mounted disks, while the Node screen is open.
    pub mounts: Option<Vec<Mount>>,
    /// The busiest processes, most CPU first, while the Node screen is open.
    pub processes: Option<Vec<Process>>,
}

/// Each process's ticks, by its id and start.
type ProcessTicks = HashMap<(u32, u64), u64>;

/// Reads the host, keeping the previous CPU counters to turn them into usage.
#[derive(Debug, Default)]
#[cfg_attr(not(target_os = "linux"), expect(dead_code, reason = "the host is only read on Linux"))]
pub struct Reader {
    /// The data directory whose disk is reported, when the node runs on this host.
    datadir: Option<PathBuf>,
    /// The CPU counters of the previous reading.
    previous: Option<CpuTicks>,
    /// The `stat` file of the block device holding the data directory.
    block_stat: Option<String>,
    /// The sectors read and written at the previous reading, and when.
    previous_io: Option<((u64, u64), std::time::Instant)>,
    /// Each process's ticks at the previous reading of the processes, by id and start, and the
    /// CPU's total ticks then.
    previous_processes: Option<(ProcessTicks, u64)>,
    /// The mounted disks last read, and when; sent again until [`MOUNTS_EVERY`] has passed.
    mounts: Option<(std::time::Instant, Vec<Mount>)>,
    /// The processes last read, and when; sent again until [`PROCESSES_EVERY`] has passed.
    processes: Option<(std::time::Instant, Vec<Process>)>,
}

/// How often the mounted disks are read for the Node screen: they rarely change, and a mount that
/// no longer answers can hold up the reading.
#[cfg(any(target_os = "linux", test))]
const MOUNTS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
/// How often the processes are read for the Node screen, however short the interval: a full scan
/// of `/proc` opens a file for every process.
#[cfg(any(target_os = "linux", test))]
const PROCESSES_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether something last read at `last` is to be read again at `now`, every `every`: when never
/// read, once `every` has passed, or when the clock seems to have gone back.
#[cfg(any(target_os = "linux", test))]
fn due(last: Option<std::time::Instant>, now: std::time::Instant, every: std::time::Duration) -> bool {
    last.is_none_or(|last| now.checked_duration_since(last).is_none_or(|since| since >= every))
}

impl Reader {
    /// A reader reporting the disk of `datadir`, if given.
    pub fn new(datadir: Option<PathBuf>) -> Self {
        let block_stat = datadir.as_deref().and_then(block_stat);
        Self {
            datadir,
            previous: None,
            block_stat,
            previous_io: None,
            previous_processes: None,
            mounts: None,
            processes: None,
        }
    }

    /// Reads everything it can now, with the disks and processes if `details`; `None` off Linux.
    #[cfg(target_os = "linux")]
    pub fn sample(&mut self, details: bool) -> Option<Sample> {
        let read = |path: &str| {
            crate::io::read_file_to_string(std::path::Path::new(path), crate::limits::PROC_FILE_BYTES).ok()
        };
        let ticks = read("/proc/stat").as_deref().and_then(parse_stat);
        let cpu = match (&self.previous, &ticks) {
            (Some(before), Some(now)) => now.total.usage_since(before.total).map(|total| {
                let cores =
                    now.cores.iter().zip(&before.cores).map(|(n, b)| n.usage_since(*b).unwrap_or(0.0)).collect();
                (total, cores)
            }),
            _ => None,
        };
        let cores = ticks.as_ref().map_or(0, |t| t.cores.len());
        let memory = read("/proc/meminfo").as_deref().and_then(parse_meminfo);
        let (mounts, processes) = if details {
            let now = std::time::Instant::now();
            if due(self.mounts.as_ref().map(|(at, _)| *at), now, MOUNTS_EVERY) {
                self.mounts = Some((now, mounts()));
            }
            // Each process's CPU share runs from the scan before to this one, whatever readings
            // came between.
            if due(self.processes.as_ref().map(|(at, _)| *at), now, PROCESSES_EVERY) {
                let total = ticks.as_ref().map(|t| t.total.busy.saturating_add(t.total.idle));
                self.processes = Some((now, self.processes(total)));
            }
            (self.mounts.as_ref().map(|(_, m)| m.clone()), self.processes.as_ref().map(|(_, p)| p.clone()))
        } else {
            self.previous_processes = None;
            self.mounts = None;
            self.processes = None;
            (None, None)
        };
        if ticks.is_some() {
            self.previous = ticks;
        }
        let khz = |file: &str| {
            read(&format!("/sys/devices/system/cpu/cpu0/cpufreq/{file}"))
                .as_deref()
                .and_then(parse_number)
                .and_then(|v| u64::try_from(v).ok())
        };
        let frequency = khz("scaling_cur_freq").zip(khz("cpuinfo_max_freq")).map(|(now, max)| (now / 1000, max / 1000));
        let sectors = self.block_stat.as_deref().and_then(read).as_deref().and_then(parse_block_stat);
        let now = std::time::Instant::now();
        let disk_io = match (self.previous_io, sectors) {
            (Some(((read_before, written_before), then)), Some((read_now, written_now))) => {
                let seconds = now.duration_since(then).as_secs_f64();
                let rate = |now: u64, before: u64| now.checked_sub(before).map(|s| s as f64 * SECTOR_BYTES / seconds);
                (seconds > 0.0).then(|| rate(read_now, read_before).zip(rate(written_now, written_before))).flatten()
            }
            _ => None,
        };
        self.previous_io = sectors.map(|s| (s, now));
        Some(Sample {
            at: 0.0,
            cpu,
            memory,
            load: read("/proc/loadavg").as_deref().and_then(parse_loadavg),
            frequency,
            cores,
            temperature: temperature(&read),
            disk: self.datadir.as_deref().and_then(disk),
            uptime: read("/proc/uptime").as_deref().and_then(parse_uptime),
            disk_io,
            mounts,
            processes,
        })
    }

    /// The busiest processes, at most [`crate::limits::PROCESSES_KEPT`] of the first
    /// [`crate::limits::PROCESSES_READ`] in `/proc`, with their CPU since the previous reading, when
    /// the CPU had run `total` ticks; a process that can't be read, having ended, is left out.
    #[cfg(target_os = "linux")]
    fn processes(&mut self, total: Option<u64>) -> Vec<Process> {
        let stats: Vec<ProcessStat> = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<u32>().ok())
            .take(crate::limits::PROCESSES_READ)
            .filter_map(|pid| {
                let path = format!("/proc/{pid}/stat");
                let text = crate::io::read_file_to_string(std::path::Path::new(&path), crate::limits::PROC_FILE_BYTES);
                parse_process_stat(&text.ok()?)
            })
            .collect();
        let elapsed = match (&self.previous_processes, total) {
            (Some((_, before)), Some(now)) => now.checked_sub(*before).filter(|&t| t > 0),
            _ => None,
        };
        let page = u64::try_from(rustix::param::page_size()).unwrap_or(4096);
        let mut processes: Vec<(Process, &ProcessStat)> = stats
            .iter()
            .map(|stat| {
                let before = self.previous_processes.as_ref().and_then(|(map, _)| map.get(&(stat.pid, stat.start)));
                let cpu =
                    elapsed.zip(before).map(|(all, before)| (ratio(stat.ticks.saturating_sub(*before), all)).min(1.0));
                let process = Process {
                    pid: stat.pid,
                    command: String::new(),
                    threads: stat.threads,
                    cpu,
                    memory: stat.pages.saturating_mul(page),
                };
                (process, stat)
            })
            .collect();
        processes.sort_by(|(a, _), (b, _)| {
            b.cpu.unwrap_or(0.0).total_cmp(&a.cpu.unwrap_or(0.0)).then(b.memory.cmp(&a.memory)).then(a.pid.cmp(&b.pid))
        });
        processes.truncate(crate::limits::PROCESSES_KEPT);
        let kept = processes
            .into_iter()
            .map(|(mut process, stat)| {
                let path = format!("/proc/{}/cmdline", process.pid);
                // Only as much as the program's name can take: the arguments after it may hold
                // passwords, so the read is bounded and wiped when dropped.
                let line = crate::io::read_file_start(std::path::Path::new(&path), COMMAND_LINE_BYTES).ok();
                process.command =
                    line.as_deref().and_then(|l| parse_cmdline(l)).unwrap_or_else(|| format!("[{}]", stat.name));
                process
            })
            .collect();
        self.previous_processes =
            total.map(|total| (stats.iter().map(|s| ((s.pid, s.start), s.ticks)).collect(), total));
        kept
    }

    /// Reads nothing: the system panel is Linux only.
    #[cfg(not(target_os = "linux"))]
    pub fn sample(&mut self, _details: bool) -> Option<Sample> {
        None
    }
}

/// The mounted disks, as [`parse_mountinfo`] finds them, with their space; one whose space can't be
/// read is left out. As for the data directory's disk, `statvfs` can block on a mount that no longer
/// answers.
#[cfg(target_os = "linux")]
fn mounts() -> Vec<Mount> {
    let path = std::path::Path::new("/proc/self/mountinfo");
    let Ok(text) = crate::io::read_file_to_string(path, crate::limits::MOUNTINFO_BYTES) else { return Vec::new() };
    parse_mountinfo(&text)
        .into_iter()
        .filter_map(|point| {
            let (free, total) = disk(std::path::Path::new(&point))?;
            (total > 0).then_some(Mount { point, free, total })
        })
        .collect()
}

/// How many thermal zones are looked at for the CPU's temperature.
#[cfg(target_os = "linux")]
const THERMAL_ZONES: usize = 16;

/// The CPU temperature: the first thermal zone whose type names the CPU or the package, or zone 0.
#[cfg(target_os = "linux")]
fn temperature(read: &impl Fn(&str) -> Option<String>) -> Option<f64> {
    let zone = (0..THERMAL_ZONES)
        .find(|i| {
            read(&format!("/sys/class/thermal/thermal_zone{i}/type")).is_some_and(|kind| {
                let kind = kind.trim().to_ascii_lowercase();
                kind.contains("cpu") || kind.contains("pkg") || kind.contains("soc")
            })
        })
        .unwrap_or(0);
    let millidegrees =
        read(&format!("/sys/class/thermal/thermal_zone{zone}/temp")).as_deref().and_then(parse_number)?;
    let degrees = f64::from(i32::try_from(millidegrees).ok()?) / 1000.0;
    (-50.0..=150.0).contains(&degrees).then_some(degrees)
}

/// The `stat` file in `/sys` of the block device holding `path`: a partition's has the same fields
/// as a disk's.
#[cfg(target_os = "linux")]
fn block_stat(path: &std::path::Path) -> Option<String> {
    let device = rustix::fs::stat(path).ok()?.st_dev;
    Some(format!("/sys/dev/block/{}:{}/stat", rustix::fs::major(device), rustix::fs::minor(device)))
}

/// Nothing off Linux.
#[cfg(not(target_os = "linux"))]
fn block_stat(_path: &std::path::Path) -> Option<String> {
    None
}

/// Free and total bytes of the filesystem holding `path`. On a mount that no longer answers, such
/// as a USB disk that was pulled out, `statvfs` can block: the reader runs on its own thread, so
/// the dashboard stays up, but the host's readings stand still until it returns.
#[cfg(target_os = "linux")]
fn disk(path: &std::path::Path) -> Option<(u64, u64)> {
    let stats = rustix::fs::statvfs(path).ok()?;
    let free = stats.f_bavail.checked_mul(stats.f_frsize)?;
    let total = stats.f_blocks.checked_mul(stats.f_frsize)?;
    Some((free, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `/proc/stat` with two cores, then a second reading.
    const STAT: &str = "cpu  100 10 50 800 40 0 0 0 0 0\ncpu0 60 5 30 390 15 0 0 0 0 0\ncpu1 40 5 20 410 25 0 0 0 0 0\nintr 1 2 3\nctxt 5\n";
    /// The same, later.
    const STAT_LATER: &str =
        "cpu  200 10 100 850 40 0 0 0 0 0\ncpu0 160 5 30 390 15 0 0 0 0 0\ncpu1 40 5 70 460 25 0 0 0 0 0\n";

    /// Usage from two readings of `/proc/stat`, total and per core.
    #[test]
    fn cpu() {
        let before = parse_stat(STAT).unwrap();
        assert_eq!(before.total, Ticks { busy: 160, idle: 840 });
        assert_eq!(before.cores.len(), 2);
        let after = parse_stat(STAT_LATER).unwrap();
        // 150 busy ticks out of 200.
        assert!((after.total.usage_since(before.total).unwrap() - 0.75).abs() < 1e-9);
        assert!((after.cores[0].usage_since(before.cores[0]).unwrap() - 1.0).abs() < 1e-9);
        assert!((after.cores[1].usage_since(before.cores[1]).unwrap() - 0.5).abs() < 1e-9);
        assert_eq!(before.total.usage_since(after.total), None);
        assert_eq!(before.total.usage_since(before.total), None);
        assert_eq!(parse_stat("intr 1 2\n"), None);
        assert_eq!(parse_stat("cpu 1 2\n"), None);
    }

    /// Big counters keep their ratio.
    #[test]
    fn large_ratios() {
        assert!((ratio(u64::MAX / 4, u64::MAX / 2) - 0.5).abs() < 1e-6);
        assert!((ratio(3, 4) - 0.75).abs() < 1e-12);
    }

    /// `/proc/meminfo` in kB; without swap; missing keys.
    #[test]
    fn memory() {
        let text = "MemTotal:        8000000 kB\nMemFree:  100 kB\nMemAvailable:    6000000 kB\nSwapTotal:       2000000 kB\nSwapFree:        1500000 kB\n";
        let memory = parse_meminfo(text).unwrap();
        assert_eq!(memory.total, 8_000_000 * 1024);
        assert_eq!(memory.available, 6_000_000 * 1024);
        assert_eq!((memory.swap_total, memory.swap_free), (2_000_000 * 1024, 1_500_000 * 1024));
        assert_eq!((memory.free, memory.cached), (100 * 1024, 0));
        let cached = parse_meminfo("MemTotal: 10 kB\nMemAvailable: 5 kB\nCached: 3 kB\nSwapCached: 1 kB\n").unwrap();
        assert_eq!(cached.cached, 3 * 1024);
        let no_swap = parse_meminfo("MemTotal: 10 kB\nMemAvailable: 5 kB\n").unwrap();
        assert_eq!(no_swap.swap_total, 0);
        assert_eq!(parse_meminfo("MemTotal: 10 kB\n"), None);
    }

    /// `/proc/loadavg` and single numbers.
    #[test]
    fn load_and_numbers() {
        assert_eq!(parse_loadavg("0.25 0.22 0.19 4/254 58544\n"), Some([0.25, 0.22, 0.19]));
        assert_eq!(parse_loadavg("0.25 x 0.19"), None);
        assert_eq!(parse_loadavg("0.25 NaN 0.19"), None);
        assert_eq!(parse_uptime("1234567.89 4321.00\n"), Some(1_234_567));
        assert_eq!(parse_uptime("-1 2"), None);
        assert_eq!(parse_uptime(""), None);
        // A partition's stat: 2,048 sectors read, 4,096 written.
        let stat = "    5131      240   2048     2153    10302    15634   4096    67812        0    39124    69965";
        assert_eq!(parse_block_stat(stat), Some((2048, 4096)));
        assert_eq!(parse_block_stat("1 2 3"), None);
        assert_eq!(parse_number("1800000\n"), Some(1_800_000));
        assert_eq!(parse_number("-5000"), Some(-5000));
        assert_eq!(parse_number("hot"), None);
    }

    /// On the Node screen the processes are read at most every two seconds and the disks every
    /// thirty, whatever the interval; again at once if the clock went back.
    #[test]
    fn read_again() {
        let start = std::time::Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        assert!(due(None, start, PROCESSES_EVERY));
        // At a 500 ms interval, the processes every fourth reading, the disks every sixtieth.
        let readings: Vec<std::time::Instant> = (0..120).map(|i| at(500 * i)).collect();
        for (every, reads) in [(PROCESSES_EVERY, 30), (MOUNTS_EVERY, 2)] {
            let mut last = None;
            let mut count = 0;
            for &now in &readings {
                if due(last, now, every) {
                    last = Some(now);
                    count += 1;
                }
            }
            assert_eq!(count, reads, "{every:?}");
        }
        // A clock that went back reads again rather than waiting.
        assert!(due(Some(at(5000)), at(1000), MOUNTS_EVERY));
    }

    /// The block devices' mounts, once each, without loop devices, bind mounts of a directory or
    /// pseudo filesystems; escaped spaces read back.
    #[test]
    fn mounts() {
        let text = "\
22 1 179:2 / / rw,noatime shared:1 - ext4 /dev/mmcblk0p2 rw
23 22 0:5 / /dev rw,nosuid shared:2 - devtmpfs udev rw
25 22 179:1 / /boot/firmware rw,relatime shared:3 - vfat /dev/mmcblk0p1 rw
40 22 8:1 / /mnt/my\\040disk rw,noatime shared:4 - ext4 /dev/sda1 rw
41 22 8:1 /data /srv/data rw,noatime shared:4 - ext4 /dev/sda1 rw
42 22 8:1 / /again rw - ext4 /dev/sda1 rw
43 22 7:0 / /snap/core/1 ro - squashfs /dev/loop0 ro
44 22 0:30 / /run rw - tmpfs tmpfs rw
broken line
";
        assert_eq!(parse_mountinfo(text), ["/", "/boot/firmware", "/mnt/my disk"]);
        assert_eq!(unescape("a\\134b\\x\\999"), "a\\b\\x\\999");
        let many: String = (0..40).map(|i| format!("{i} 1 8:{i} / /m{i} rw - ext4 /dev/sd{i} rw\n")).collect();
        assert_eq!(parse_mountinfo(&many).len(), crate::limits::MOUNTS_SHOWN);
    }

    /// A process's stat, its name holding spaces and parentheses; its program from `cmdline`, without
    /// arguments.
    #[test]
    fn processes() {
        let stat = "1234 (my (odd) name) S 1 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 7 0 5000 900000000 2048 18446744073709551615";
        let parsed = parse_process_stat(stat).unwrap();
        assert_eq!(parsed.pid, 1234);
        assert_eq!(parsed.name, "my (odd) name");
        assert_eq!((parsed.threads, parsed.ticks, parsed.start, parsed.pages), (7, 300, 5000, 2048));
        assert_eq!(parse_process_stat("1234 (short) S 1 2"), None);
        assert_eq!(parse_process_stat("x (name) S 1 1 1 0 -1 0 0 0 0 0 1 1 0 0 20 0 1 0 1 1 1"), None);
        assert_eq!(parse_cmdline(b"/usr/bin/bitcoind\0-rpcpassword=secret\0"), Some("/usr/bin/bitcoind".to_owned()));
        assert_eq!(parse_cmdline(b"sshd: user [priv] -p secret"), Some("sshd:".to_owned()));
        assert_eq!(parse_cmdline(b""), None);
        assert_eq!(parse_cmdline(b"\0\0"), None);
        // A title cut inside a character, with no NUL: the name alone, whatever follows it.
        let mut cut = b"prog: secret ".to_vec();
        cut.extend("é".repeat(150).as_bytes().get(..299).unwrap());
        assert_eq!(parse_cmdline(&cut), Some("prog:".to_owned()));
        assert_eq!(parse_cmdline(b"prog\xc3\0args"), Some("prog\u{fffd}".to_owned()));
        assert_eq!(parse_cmdline("prog\u{a0}arg".as_bytes()), Some("prog".to_owned()));
        let long = vec![b'a'; 1000];
        assert_eq!(parse_cmdline(&long).map(|p| p.len()), Some(crate::limits::COMMAND_BYTES));
    }

    /// Off Linux the reader gives nothing; on Linux it reads this machine.
    #[test]
    fn reader() {
        let mut reader = Reader::new(None);
        let first = reader.sample(false);
        if cfg!(target_os = "linux") {
            let first = first.unwrap();
            assert!(first.cpu.is_none() && first.memory.is_some() && first.cores > 0);
            assert!(first.mounts.is_none() && first.processes.is_none());
            // The second reading has usage once any tick has passed; right away there may be none.
            let second = reader.sample(true).unwrap();
            let processes = second.processes.unwrap();
            assert!(!processes.is_empty() && processes.len() <= crate::limits::PROCESSES_KEPT);
            assert!(processes.iter().all(|p| p.cpu.is_none()));
            assert!(second.mounts.is_some());
            // A process started since the second reading has no CPU yet, and none has any until a
            // tick has passed: a release build may read again within the same tick, so it waits.
            let mut cpus: Vec<f64> = Vec::new();
            for _ in 0..100 {
                std::thread::sleep(std::time::Duration::from_millis(20));
                let third = reader.sample(true).unwrap();
                cpus = third.processes.unwrap().iter().filter_map(|p| p.cpu).collect();
                if !cpus.is_empty() {
                    break;
                }
            }
            assert!(!cpus.is_empty() && cpus.iter().all(|c| (0.0..=1.0).contains(c)));
        } else {
            assert!(first.is_none());
        }
    }
}
