# 118: Host Measurement — the Session Sampler and the Host Adapter

**Status:** IMPLEMENTED 2026-12-04. §1–§8 were released in 0.7.2; the
`cgroup` category (§3.9), reading a host measure over a phase (§5.1),
the adapter's `read:` (§6.6), the `nmbrs-host` crate (§9) and host
measures in a report (§10) came after that release, and a phase's own
host series (§11) after 0.7.3.

**Owner:** `nmbrs-host` (layer L0) for every reading of the host;
`nmbrs-runtime` (`sysmon`, `sysmon_params`) for the sampler;
`nmbrs-adapter-host` (layer L4, always linked) for the adapter;
`nmbrs-metrics` (`queryapi::phase_samples`) for reading a session's
series over a phase.

A result is read against the machine it was measured on. This SRD
covers the two ways nmbrs measures that machine:

- the **session sampler** (`sysmon=`), which reads the host every few
  seconds for the whole session, and
- the **host adapter** (`adapter: host`), an op that takes one
  measurement when it runs, for a measurement that belongs at a chosen
  point in a scenario and costs too much to repeat every few seconds.

Both publish into the standard metrics flow ([SRD-40](40_metrics.md)):
the same store, the same queries, the same `metric(…)` node a
`stop_when:` reads.

## 1. Axioms

- **HM1. One metrics flow.** Host measures are gauges like any other.
  Nothing about them is a separate channel.
- **HM2. Asked for is required.** A category named in `sysmon=` that
  the host cannot supply stops the session with the reason and what to
  do. Only `sysmon=any` takes what is there, and it names what it left
  out.
- **HM3. Absent, not zero.** A measure with no reading has no sample.
  A process that is not running has no series; a category that is off
  has no gauge.
- **HM4. The sampler is cheap.** Each window reads a fixed, small set
  of `/proc` files. Anything whose cost grows with the size of the
  thing measured (a directory tree) is not a sampler category; it is
  an op.
- **HM5. No blocking on a worker.** A measurement that reads the
  filesystem at length runs on a blocking thread
  ([SRD-02](02_concurrency_model.md)).

## 2. The sampler's params

The sampler is set with session params. Each is given on the command
line (`sysmon=any`) or in the workload's `params:`, which is why each
name is one a param can have ([SRD-21](21_parameters.md)).

| Param | Default | Meaning |
|-------|---------|---------|
| `sysmon` | off | `all`, `any`, or a comma list of categories (§3) |
| `sysmon_interval` | `5` | the time between samples: a number, whole or fractional, with `ms`, `s` or `m` after it (`0.5`, `500ms`, `1m`); a bare number is seconds |
| `sysmon_membw_gbps` | none | the host's peak memory bandwidth in GB/s; required by `rambw` |
| `sysmon_procs` | none | processes to watch besides nmbrs: `name:pid` or `name:/path/to/pidfile`, comma separated |
| `sysmon_cgroups` | none | control groups to watch: `name:path`, comma separated (§3.9) |
| `sysmon_phases` | `on` | each phase also records the host's measures over itself, in `phase_sysmon_…` families under its own labels (§11); `off` records the session's families alone |

- `sysmon=all` enables every category and requires every one.
- `sysmon=any` enables every category this host supports and logs one
  line for each it skipped. It stands alone: `any,cpu` is refused.
- A named category is required (HM2).
- A sampler param given without `sysmon` is refused: it would set a
  sampler that does not run.
- `sysmon_procs` without the `proc` category is refused, for the same
  reason, and so is `sysmon_cgroups` without `cgroup`.
- `cgroup` named in `sysmon=` with no `sysmon_cgroups` is refused: it
  asks for a category with nothing to watch. Under `all` or `any` the
  category is on with nothing to watch, and one line says so.
- The params were `sysmon-interval` and `sysmon-membw-gbps` before
  2026-12-04. A hyphenated name cannot be a workload param, so they
  were renamed, and the old spelling is refused with the new name.

**Linux only, by decision.** Every reading comes from `/proc` and
`/sys`, and host measurement is offered on Linux alone. The hosts
nmbrs measures are Linux servers; another platform's figures would
come from different kernel accounting under the same family names
and would not be comparable. On another host:

- a category asked for by name is refused before the run, with the
  reason and the instruction to run without `sysmon=`;
- `sysmon=any` logs that nothing can be sampled and the session runs
  without it, so a workload that carries `sysmon: any` in its
  `params:` runs anywhere;
- a host op's `read:` is refused with the same reason (§6.6); `dir:`
  reads the filesystem and works everywhere.

`nmbrs-host::category::platform_supported` is the one place that
says so. The Linux behavior is tested on Linux, and the three
refusals above by tests compiled only off it
(`tests/host_measurement.rs`, `nmbrs-host::category`). The release
gate runs on Linux and the macOS job only builds the binary, so
those tests run when someone runs `cargo test` on such a host and
not in CI.

## 3. Categories

Every rate is the difference of two readings of a cumulative counter
over the sample window, and every gauge holds the latest window's
value. Windowing beyond that is done at query time.

### 3.1 `cpu`

`/proc/stat`. Busy time excludes `iowait`: a stall on I/O must not
read as CPU saturation. Three separate measures: the mean over all
cores, the hottest core (named in a label), and the quartiles of the
per-core distribution, by nearest rank. The quartiles are what answer
"is there headroom": one pegged core on an idle host and a saturated
host both read 1.0 on the hottest core, and only the median tells them
apart.

### 3.2 `io`

`/proc/diskstats`.

- **Utilization:** `Δio_ticks / Δwall` per device, the quantity
  `iostat -x` calls `%util`. Only the busiest device is recorded, with
  the device named.
- **Throughput:** bytes and operations read and written per second,
  for each whole device. A partition is not reported: its counters are
  part of its device's, and reporting both would count a byte twice. A
  whole device is one with a directory in `/sys/block` that is not a
  loop, RAM or compressed-RAM device.

### 3.3 `ram`

`/proc/meminfo`. Two measures: `(MemTotal − MemAvailable) / MemTotal`,
what is claimed and not readily reclaimable; and
`(MemTotal − MemFree) / MemTotal`, everything touched, page cache
included. On a database host the second sits near 1 by design.

### 3.4 `rambw`

Memory bandwidth from resctrl (`/sys/fs/resctrl/mon_data`), as a
share of `sysmon_membw_gbps`. Requires the resctrl filesystem mounted
with monitoring, and the peak given.

### 3.5 `storage`

statvfs over every writable `/dev/`-backed mount in `/proc/mounts`,
one per source device: `1 − available/total`. Only the fullest is
recorded, with the mount point named. Read-only mounts are left out;
an image mount is full by construction.

### 3.6 `net`

`/proc/net/dev`. Bytes received and sent per second, for each
interface but the loopback. An interface that has never carried a
byte has no series.

### 3.7 `pressure`

`/proc/pressure/{cpu,memory,io}`: the share of the window in which
tasks were stalled for want of the resource, from the `total=` stall
time. `some` is the share in which at least one task was stalled;
`full`, reported for memory and I/O, the share in which every
runnable task was. Utilization says how much of a resource is used;
pressure says whether work is waiting for it.

Requires a kernel with pressure stall information (4.20 or later,
`CONFIG_PSI`, not booted with `psi=0`), visible to the process.

### 3.8 `proc`

`/proc/<pid>/stat` and `/proc/<pid>/io`, for nmbrs itself (named
`nmbrs`, always) and each process `sysmon_procs` names.

- CPU in cores: CPU time over wall time, so 1.0 is one core kept busy.
- Resident memory in bytes, and the thread count.
- Bytes read from and written to storage per second. `/proc/<pid>/io`
  of another user's process is not readable; that process then has no
  I/O series, and its other series are unaffected.

A pidfile is read again every window, so a process that restarts is
followed; its first window as a new process has no reading. A process
that is not running has no series, and its absence is logged once each
time it goes missing.

How much of the host the load generator itself takes is part of
reading any result, which is why nmbrs is always watched.

### 3.9 `cgroup`

A control group is the kernel's own account of a service: every
process in it, across restarts, with its storage I/O divided by
device. It answers what `proc` cannot: which share of a device's I/O
was the server's, when the load generator reads from the same host.
The files are readable without privilege, where `/proc/<pid>/io` of
another user's process is not.

`sysmon_cgroups=node:system.slice/db.service` names each group to
watch. The path is the group's directory, given under
`/sys/fs/cgroup` or in full. Nothing is watched by default: nmbrs's
own group is whatever started it, often a login session it shares
with other programs, and a series named for nmbrs that counted them
would be wrong.

- CPU in cores, from `usage_usec` of `cpu.stat`.
- Memory in bytes, from `memory.current`.
- Bytes and operations read and written per second for each device,
  from `io.stat`. A device is named as `/proc/diskstats` names it.

Requires the unified (version 2) hierarchy at `/sys/fs/cgroup`. A
group whose directory is not there has no series, and its absence is
logged once each time it goes missing. A measure whose controller is
not enabled for the group (no `io.stat`, say) has no series; the
group's other series are unaffected.

## 4. The sampler's series

Host-wide gauges are registered on the session component and carry
its labels. A gauge with a subject (a device, core, mount, interface
or process) is one series per subject, in a cell under the session
component, with the subject as a label.

| Family | Subject label | Category | Unit |
|--------|---------------|----------|------|
| `sysmon_cpu_util` | | cpu | fraction |
| `sysmon_cpu_core_p25`, `_p50`, `_p75` | | cpu | fraction |
| `sysmon_cpu_core_max` | `core` | cpu | fraction |
| `sysmon_io_util` | `device` | io | fraction |
| `sysmon_io_read_bytes_per_s`, `sysmon_io_write_bytes_per_s` | `device` | io | bytes/s |
| `sysmon_io_read_ops_per_s`, `sysmon_io_write_ops_per_s` | `device` | io | ops/s |
| `sysmon_ram_util`, `sysmon_ram_util_cached` | | ram | fraction |
| `sysmon_rambw_util` | | rambw | fraction |
| `sysmon_storage_util` | `mount` | storage | fraction |
| `sysmon_net_rx_bytes_per_s`, `sysmon_net_tx_bytes_per_s` | `iface` | net | bytes/s |
| `sysmon_pressure_cpu`, `sysmon_pressure_mem`, `sysmon_pressure_io` | | pressure | fraction |
| `sysmon_pressure_mem_full`, `sysmon_pressure_io_full` | | pressure | fraction |
| `sysmon_proc_cpu_cores` | `proc` | proc | cores |
| `sysmon_proc_rss_bytes` | `proc` | proc | bytes |
| `sysmon_proc_threads` | `proc` | proc | count |
| `sysmon_proc_read_bytes_per_s`, `sysmon_proc_write_bytes_per_s` | `proc` | proc | bytes/s |
| `sysmon_cgroup_cpu_cores` | `cgroup` | cgroup | cores |
| `sysmon_cgroup_mem_bytes` | `cgroup` | cgroup | bytes |
| `sysmon_cgroup_io_read_bytes_per_s`, `sysmon_cgroup_io_write_bytes_per_s` | `cgroup`, `device` | cgroup | bytes/s |
| `sysmon_cgroup_io_read_ops_per_s`, `sysmon_cgroup_io_write_ops_per_s` | `cgroup`, `device` | cgroup | ops/s |

The table in `sysmon::gauges::FAMILIES` is what is registered, and is
this list.

## 5. Reading a host measure

The series belong to the session, so a phase reads one whether or not
it has anything to do with the host:

```yaml
stop_when:
  - when: "metric('sysmon_pressure_io', 'value') > 0.25"
  - when: "metric('sysmon_proc_rss_bytes, proc=nmbrs', 'value') > 8e9"
```

After the run, `nmbrs metrics query sysmon_cpu_util` and a report
([SRD-46](46_reports.md)) read them from the session's store. The
value a host measure had when a phase ended is the series' value at
the phase's end time ([SRD-92](92_readout_layout_contract.md)).

Each window is also handed to the display observer. Its status strip
is a row of meters, each a share between nothing and all, so it holds
the categories that are shares: the five original ones and `pressure`,
whose meter is the greatest of the three resources' stalled shares.
The detail line beside the strip names every subject: the busiest
device, core and filesystem, the resource most waited on, and then
the amounts that have no meter, which are the busiest interface's
throughput and each watched process's and control group's CPU and
memory (three of each by name, the rest counted).

### 5.1 Over a phase: `phase_samples`

A host series belongs to the session and has no `phase` label, so
`sysmon_cpu_util{phase="load"}` selects nothing. A sample is not
tagged with the phase that was running when it was taken: phases run
concurrently, and one sample would belong to several. Which samples
count toward a phase is decided when the series is read, by the
reserved matcher `phase_samples`:

```
sysmon_cpu_util{phase="load", phase_samples="overlapping"}
```

With `phase_samples` in a selector, each matching series is read once
for each activation of each phase, and comes back as one series per
activation that carries the activation's labels (`phase`, and the
labels of any sweep it ran under) beside its own. Every other matcher
in the selector is applied to that combined label set, so
`phase="load"` picks the phase and `proc="node"` the process. The
result groups and joins with the phase's own series: `by (phase)`,
`by (shard)`.

**When a phase ran.** An activation's time is taken from its own
`result_success` series ([SRD-91](91_op_outcome_metrics.md)), which
every phase records and whose samples each cover an exact stretch of
the activation: the time from `timestamp − interval` to `timestamp`.
An activation is one such series, and its *frame* is each of that
series' sample windows. This is the store's one account of when a
phase ran; the reports' `span()` reads the same samples. A series and
an activation of one session are matched by time alone: a frame is a
stretch of the clock, and the session's series belong to no one
execution of it. A reader that asks for one execution
([SRD-77](77_working_sessions_and_refine.md) §Invariants, 6) is asking
for that execution's activations: the session's series is read for
each of them, whichever execution it is. Where a store holds several sessions
([SRD-116 §13](116_report_presentation.md)), whose clocks may
overlap, an activation frames only the series of its own session.

**Which samples.** A stored sample of the host series also covers a
window, from `timestamp − interval` to `timestamp`, and its value is
the last one written in it. The matcher's value says how a sample
window must stand to a frame to count:

| `phase_samples=` | Samples that count | Use |
|------------------|--------------------|-----|
| `within` | those whose window lies wholly inside the frame | a measure of the phase alone, with nothing from before or after it; empty for a phase shorter than a sample |
| `overlapping` | those whose window shares any time with the frame | every sample that saw any of the phase; never empty for a phase the sampler was running in |
| `nearest` | one: the last sample taken inside the frame, or failing that the one taken closest to it, before or after | one value for the phase, whatever its length |
| `closing` | one: the first sample taken at or after the frame's end | the state the phase left, as first seen once it was over |

A sample is *taken* at its timestamp. `nearest` and `closing` yield
one sample for each frame. A phase that never ran, or whose frame has
no sample that counts, has no series (HM3).

The rules:

- A series that a phase recorded itself is that phase's already. Where
  an activation has its own series of the family, that series is the
  answer for the activation, whole and whatever the mode, and nothing
  is read over it. The matcher is for the session's families; the
  families a phase records of the host have their own names (§11) and
  need none.
- The value must be one of the four; another is refused with the
  list.
- The matcher is answered from a session's store. A read of the live
  run (`metric(…)` in a `stop_when:`) refuses it: the frames of a
  phase still running are not yet written.
- The resolution in time is the store's. The store keeps the
  sampler's families at the declared cadence nearest above
  `sysmon_interval`, and writes them once more when the session ends:
  with the default cadences, every 10 seconds at the default interval
  of 5, and every second at an interval of a second or less. Every
  other family is kept at the store's own 30 seconds
  ([SRD-42](42_windowed_metrics.md)). The sampler's families and the
  rest go to the store as two subscriptions of the one reporter at the
  two cadences, each handed its own families
  (`nmbrs-runtime::store_cadence`), and the metrics log is kept the
  same way. A phase shorter than a stored window is read from the
  window that covers it, which `overlapping`, `nearest` and `closing`
  find and `within` does not; set `sysmon_interval` under the length
  of the shortest phase that is to be read `within`.
- Nothing the sampler read is lost to that. A stored sample's value is
  the last reading of its window, and beside it are the least, the
  greatest and the mean of every reading in the window
  ([SRD-42](42_windowed_metrics.md)), read as `F_min`, `F_max` and
  `F_mean`:

  ```
  sysmon_pressure_io_max{phase="load", phase_samples="overlapping"}
  ```

  A peak between two stored samples is in `F_max`. What a sample
  cannot say is when in its window the peak was, so for a phase
  that ends inside a window, the window's statistics include readings
  from after it.

On the command line the matcher is written out, or added to every
selector of a query by two flags:

```
nmbrs metrics query sysmon_cpu_util --phase load --phase-samples overlapping
nmbrs metrics query sysmon_pressure_io --phase-samples nearest
nmbrs metrics query sysmon_cpu_util --phase load --phase-samples within --range all --all-samples
```

`--phase <name>` adds `phase="<name>"` and `--phase-samples <mode>`
adds the matcher, each to a selector that does not already carry that
label. `--phase-samples` alone reads every phase, one series each.
An instant query of a series read this way gives the last sample that
counts, looked for over the whole run and not only in the staleness
window before the store's last sample; `--range all --all-samples`
lists every sample that counts.

## 6. The host adapter

`adapter: host` measures when its op runs. It has one measurement so
far: the disk space a directory takes.

### 6.1 Fields

```yaml
ops:
  size:
    adapter: host
    dir: "{data_dir}"
    label: data
```

| Field | Default | Meaning |
|-------|---------|---------|
| `dir` | required | the directory to measure |
| `label` | the op's name | the `dir` label of the op's series |
| `missing` | `error` | `zero` reports an empty directory when `dir:` is not there |
| `unreadable` | `error` | `skip` leaves out, and counts, an entry that may not be examined |

Every field is fixed when the op is built; none varies by cycle. The
field is `dir:` and not `measure: dir` with a `path:` because
`measure` is a core op key. The other measurement is another field,
`read:` (§6.6), and an op has exactly one of the two.

### 6.2 What is counted

The walk counts as `du` counts:

- `bytes` is the space allocated on disk: each entry's block count
  times 512. It is less than the length for a sparse file and more
  for a small one, and it is what filling a disk is measured in.
- `apparent_bytes` is the sum of the entries' lengths.
- A file with several hard links under the directory is counted once.
- A symbolic link is counted as the link and never followed.
- The directory itself and every directory under it are counted in
  both sizes and in `dirs`; everything else is a file.
- The walk crosses onto other filesystems mounted under the
  directory.

A database rewrites its files while it runs. An entry that is gone by
the time it is examined is skipped: it was deleted during the walk
and takes no space. The measurement of a directory under write is a
reading taken over the walk's duration, not of one instant.

### 6.3 The result

The op's result is a mapping, for `capture:` and `result:`:

| Member | Meaning |
|--------|---------|
| `path` | the directory, as given |
| `bytes`, `apparent_bytes` | §6.2 |
| `files`, `dirs` | entries counted |
| `unreadable` | entries left out under `unreadable: skip` |
| `fs_total_bytes`, `fs_available_bytes` | the filesystem the directory is on; absent when it cannot be asked |
| `elapsed_ns` | how long the walk took |

The last measurement is also published as gauges with the label
`dir=<label>`: `host_dir_bytes`, `host_dir_apparent_bytes`,
`host_dir_files`, `host_dir_unreadable`, `host_dir_fs_total_bytes`
and `host_dir_fs_available_bytes`. They carry the labels of the phase
the op ran in, so a measurement taken before a load and one taken
after it are two series:

```
host_dir_bytes{dir="data",phase="before",…} = 4096
host_dir_bytes{dir="data",phase="after",…}  = 212992
```

### 6.4 At the beginning or the end of a phase

A measurement is placed in a scenario as a phase of its own:

```yaml
scenarios:
  default: [size_before, load, size_after]
phases:
  size_before:
    cycles: 1
    ops:
      size: { adapter: host, dir: "{data_dir}", label: data }
```

An op in the load phase itself would run on that phase's cycles, once
per stanza, which is neither the beginning nor the end.

### 6.5 Errors

| Error | When |
|-------|------|
| `host_dir_unreadable` | the directory is missing (without `missing: zero`), is not a directory, may not be listed, or holds an entry that may not be examined (without `unreadable: skip`). The entry is named. |
| `host_measure_failed` | the measurement's thread did not finish |

Neither is retryable.

### 6.6 `read:` — the sampler's subsystems, read once

```yaml
phases:
  host_before:
    cycles: 1
    ops:
      counters:
        adapter: host
        read: [io, net, proc, cgroup]
        procs: "node:/var/run/node.pid"
        cgroups: "node:system.slice/db.service"
```

| Field | Default | Meaning |
|-------|---------|---------|
| `read` | | the sampler's categories (§3) to read, by the same names: a list, or one comma-separated text |
| `procs` | none | processes to read besides nmbrs, written as `sysmon_procs` is; requires `proc` in `read:` |
| `cgroups` | none | control groups to read, written as `sysmon_cgroups` is; required by, and requires, `cgroup` in `read:` |

The sampler records a rate for each window; a phase's total can only
be estimated from those. This op reads the counters the rates are
taken from, at a moment the scenario chooses. Read before a phase and
again after it, the difference is that phase's exact total: bytes
written to a device, CPU time a server took, time stalled.

- An op has exactly one of `dir:` and `read:`. An op with both or
  neither is refused when it is built. `label`, `missing` and
  `unreadable` belong to `dir:`, and `procs` and `cgroups` to `read:`;
  each is refused beside the other.
- Every category named is required (HM2): one the host cannot supply
  fails the op's construction with the reason the sampler gives.
  There is no `all` and no `any`; an op states what it reads.
- `rambw` needs no peak here: the op publishes bytes, not a share.
- Linux only, as the sampler is.
- The reading runs on a blocking thread (HM5): `storage` asks every
  mounted filesystem.

Each reading is published as gauges with the labels of the phase the
op ran in (§7), so two phases' readings are two series. A family
whose name ends in `_total` holds a kernel counter as read, counted
from boot (for a process or a control group, from its start), and
means something only as a difference between two readings.

| Family | Subject labels | Category | Unit |
|--------|----------------|----------|------|
| `host_cpu_busy_seconds_total`, `host_cpu_seconds_total` | | cpu | seconds, summed over cores |
| `host_io_read_bytes_total`, `host_io_write_bytes_total` | `device` | io | bytes |
| `host_io_read_ops_total`, `host_io_write_ops_total` | `device` | io | ops |
| `host_io_busy_seconds_total` | `device` | io | seconds |
| `host_ram_total_bytes`, `host_ram_available_bytes`, `host_ram_free_bytes` | | ram | bytes |
| `host_rambw_bytes_total` | | rambw | bytes |
| `host_storage_total_bytes`, `host_storage_available_bytes` | `mount` | storage | bytes |
| `host_net_rx_bytes_total`, `host_net_tx_bytes_total` | `iface` | net | bytes |
| `host_pressure_cpu_seconds_total`, `host_pressure_mem_seconds_total`, `host_pressure_io_seconds_total` | | pressure | seconds stalled |
| `host_pressure_mem_full_seconds_total`, `host_pressure_io_full_seconds_total` | | pressure | seconds stalled |
| `host_proc_cpu_seconds_total` | `proc` | proc | seconds |
| `host_proc_read_bytes_total`, `host_proc_write_bytes_total` | `proc` | proc | bytes |
| `host_proc_rss_bytes`, `host_proc_threads` | `proc` | proc | bytes, count |
| `host_proc_pid` | `proc` | proc | the process id read |
| `host_cgroup_cpu_seconds_total` | `cgroup` | cgroup | seconds |
| `host_cgroup_mem_bytes` | `cgroup` | cgroup | bytes |
| `host_cgroup_io_read_bytes_total`, `host_cgroup_io_write_bytes_total` | `cgroup`, `device` | cgroup | bytes |
| `host_cgroup_io_read_ops_total`, `host_cgroup_io_write_ops_total` | `cgroup`, `device` | cgroup | ops |

Where the sampler records only the busiest device and the fullest
mount, the op publishes every whole device and every writable mount:
a reading taken once has no reason to keep one.

The op's result is a mapping with one member per measure, named as
the family is without `host_`. A measure of the host as a whole is a
number; a measure with a subject is a mapping from subject to number
(for a control group's I/O, from group to device to number).

HM3 holds: a process or group that is not there, or a counter that
cannot be read, has no series and no member, and the op logs which.

**A process that restarted between two readings** has counters that
began again, and the difference of the two is wrong. `host_proc_pid`
is published so that it can be seen: the two readings of one process
have one pid. A control group's counters outlast its processes, which
is one more reason to read a service by its group.

## 7. What the build settled

- **Adapter metrics carry their phase's labels.** A dispenser's
  `adapter_metrics()` names only what the adapter knows. The activity
  used to pass those labels through as they were, so the series had no
  session or phase and two phases' series were one. The activity now
  adds its component's labels, and the adapter's refine them. This
  holds for every adapter.
- **A workload param's name is checked.** A name that cannot be a
  binding's (`warm-up`) was reported as a syntax error in generated
  source, or as an unused param. It is now refused by name with the
  name to write.
- **A sealed window is never dropped.** The cadence reporter hands
  each closed window to a subscriber (the store, for one) and drops
  a window when more than a fixed number of deliveries are in flight,
  so that a wedged sink cannot pile up waiters. A quiesce, a scope
  close and the shutdown flush seal one window per component all at
  once, and with more components than the limit (eight) the windows
  past it were dropped with no diagnostic. On a host with fourteen
  block devices that lost several devices' series from every short
  session. Sealed windows are now exempt from the limit: they are
  bounded by the number of components, and they are the last record
  of each (`cadence_reporter::fanout_owner`). This affected every
  session with more than eight metric components, not only the
  sampler.
- **Not a polydat node.** A `dir_bytes(path)` node would walk the tree
  on the worker that evaluates it (HM5). An op waits on a blocking
  thread.

- **A plain phase's designations are columns.** Structural reporting
  gave a phase under an anchored sweep its designated columns and gave
  a phase that runs once only the contract's: its `key_metrics:` were
  checked and then left out of the report. A load, a compaction and a
  read as three plain phases is the shape host measures are most
  wanted for, so the table of phases now carries each phase's
  designations (§10.1; [SRD-113](113_structural_reporting.md)).
- **A gauge keeps its window's least, greatest and mean.** The store
  wrote one reading of a host series per 30 seconds, the last, and
  what the sampler read in between was not kept. A gauge point now
  carries the statistics of its window's observations beside its
  value, for every gauge and not only the sampler's
  ([SRD-42](42_windowed_metrics.md), amended 2026-12-04). The value
  is still the last written, so no existing query changes meaning.
- **A phase is found by its own samples, not by its outcome row.**
  The frames of §5.1 are read from `result_success`, which has a
  series for each activation with its labels and, unlike an outcome
  row, the windows the activation was measured in. (When this was
  built `phase_outcomes` also kept one row for all the activations of
  a swept phase; it has a row for each since 2026-12-07,
  [SRD-76](76_phase_outcome_disposition.md).)
- **The sampler's families have their own cadence in the store**
  (2026-12-07). They were kept at the store's 30 seconds with
  everything else, so a session's series could not be read `within`
  a phase shorter than that, whatever `sysmon_interval` was. They are
  few series, and the reader of a host measure over a phase is the
  one who needs them fine, so they alone follow the sampler's
  interval; the cost at the default interval is three stored samples
  where there was one.

## 8. Open

- **Other platforms.** Linux only is the decision (§2), not a gap to
  close. Were another platform wanted, its readers would go in
  `nmbrs-host` (§9) under names that say whose accounting they are.
- **Finding a process by name.** `sysmon_procs` takes a pid or a
  pidfile. Matching a command line is not offered: it has to say what
  it does when two processes match.
- **Per-phase host series are off unless asked for.** They cost a few
  small reads per phase and per sample, and one more set of families
  in the store. Whether they should be on whenever the sampler is has
  not been decided.
- **A phase's total from the sampler.** The sampler publishes rates.
  A total over a phase is the difference of two `read:` ops (§6.6),
  which costs two phases in the scenario. A sampler that also
  published its counters would give `delta(F)` over a phase's samples
  with no change to a workload, at the store's cadence.
- **One file's size** is a likely next field of the adapter.

- **A phase's host series are families of their own.** They were
  first written under the sampler's names, `sysmon_cpu_util` with a
  `phase` label beside the session's series with none. A family then
  held a whole and its parts, told apart by one label: an aggregate
  that did not name `phase` ran over both, and a metrics system
  downstream may put them together whatever the label says. They are
  `phase_sysmon_…` (§11), and the sampler's families hold the
  session's series alone.

## 9. One reader per subsystem: `nmbrs-host`

Every reading of the host is in one crate, `nmbrs-host`, which
depends on no other nmbrs crate ([SRD-05](05_dependency_rules.md),
layer L0). The sampler and the adapter call the same functions, and
the work of §8 "Other platforms" is done once, there.

| Module | Holds |
|--------|-------|
| `category` | the category names, a set of them, and what each needs of this host |
| `cpu`, `mem`, `disk`, `net`, `pressure`, `process`, `cgroup` | each subsystem's counters, the parser of its files, and the arithmetic between two readings |
| `snapshot` | one reading of chosen categories as named measures, for the adapter's `read:` |
| `du` | the directory walk |

A parser takes text and is tested on fixtures; only the functions
named `read_*`, the watchers of a process or a group, and the walk
touch the filesystem.

`nmbrs-runtime` keeps the sampler: its task, its params, its gauges
and what it requires of a session. `nmbrs-adapter-host` keeps the op
and its fields.

## 10. Host measures in a report

A report ([SRD-46](46_reports.md)) is how these measures are read
after a run. There are two forms, one for each way of measuring.

### 10.1 The sampler's measures as a phase's key metrics

A phase designates the host measures that belong in its row
([SRD-113](113_structural_reporting.md) `key_metrics:`):

```yaml
phases:
  load:
    key_metrics:
      rows:        last(result_success)
      cpu:         avg(sysmon_cpu_util)
      io_stalled:  max(sysmon_pressure_io)
      node_cores:  avg(sysmon_cgroup_cpu_cores{cgroup="node"})
      node_writes: avg(sysmon_cgroup_io_write_bytes_per_s{cgroup="node",device="md0"})
      ram_after:   last(sysmon_ram_util, closing)
```

A designation is `agg(family)`, and two things may follow the family:

- **Matchers**, in braces, which select among the family's series.
  They are allowed on any family. Without them an aggregate runs over
  every series of the family, which for a family with a subject means
  every device or process together.
- **A sample mode** after a comma (§5.1), for a family of the session
  sampler. The default is `overlapping`.

A family whose name begins `sysmon_` is the sampler's, recorded for
the session. Its designation is synthesized with `phase_samples`, so
the column is that measure over that phase's activations and the row
is the phase's (or the sweep iteration's, under an anchor).

A phase has its own record of each measure in `phase_sysmon_…` (§11),
exact at the phase's edges, and that is the family to designate:
`cpu: avg(phase_sysmon_cpu_util)`. It is read like any series of the
phase. The session's families remain the way to read a session
recorded without it (`sysmon_phases=off`, or a release before the
phase's families).

The rules:

- A sample mode on any other family is refused: a phase's own series
  need none.
- `rate(F)` on a sampler family is refused. A sampler family is a
  level or already a rate.
- `min`, `max` and `avg` of a host family, the session's or a phase's
  own, read each stored window's
  own least, greatest and mean (`F_min`, `F_max`, `F_mean`), so the
  column is the least, the greatest or the mean of every reading the
  sampler took in the windows that count, and not of the one reading
  in each that happened to be last. The other aggregates read the
  last value.
- A phase that designates a sampler family does not turn the sampler
  on. The session does, with `sysmon=`, usually in the workload's
  `params:`. A category that was not on leaves its column empty.

**Where the column lands.** A phase under an anchored sweep puts its
designations in that view's table, a row per iteration. A phase that
runs once puts them in the table of phases, after the contract's
columns: a column is filled in the rows of the phases that designate
it and empty in the others. Phases that designate one measure under
one column name share the column. A name that another measure has
taken, or the contract has, is given its phase's name in front
(`settle_rows`).

### 10.2 A phase's totals, from two readings

Two `read:` ops (§6.6) bracket the phase, and an explicit `report:`
table subtracts one from the other. The two series differ only in
their `phase` label, which `ignoring(phase)` sets aside:

```yaml
report:
  load_totals: |
    table load_totals:
      group_by: device
      query: written: host_io_write_bytes_total{phase="host_after"} - ignoring(phase) host_io_write_bytes_total{phase="host_before"}
      query: busy_s: host_io_busy_seconds_total{phase="host_after"} - ignoring(phase) host_io_busy_seconds_total{phase="host_before"}
```

The same form gives the space a load added to a directory, from two
`dir:` ops.

The examples `host/phase_host_report.yaml` and
`host/phase_totals_report.yaml` are these two forms.
`tests/host_reports.rs` runs both as a user would and reads the
tables they render. The first also runs with the other examples; the
second reads `/proc`, so the examples' own check passes over it.

## 11. A phase's own host series

When the sampler runs, each phase records the host's measures over
itself, as series of the phase. `sysmon_phases=off` turns that off.
Each is the sampler's family with `phase_` in front:

```
phase_sysmon_cpu_util{phase="load", session="…", workload="…", exec_id="1"}
phase_sysmon_cgroup_io_write_bytes_per_s{phase="load", cgroup="node", device="md0", …}
```

They carry the phase's labels, the sweep's coordinates among them, and
no reserved matcher is needed to read them. They go where every
series of the phase goes: the store, the exposition formats, a push
to another system. A reader that knows nothing of nmbrs selects a
host measure of a phase by `phase`, as it selects that phase's
latency.

**Why the names differ.** `sysmon_cpu_util` is the host over the
session; `phase_sysmon_cpu_util` is the host over one phase. One is
not a part of the other to be summed, and one name for both would
make a family that holds a whole and its parts, told apart only by
whether `phase` is there. A reader has to know that to aggregate it
rightly, and a metrics system downstream need not honor it. With two
names, every series of a family is the same kind of thing.

### 11.1 How a phase is bracketed

The sampler's task reads the host when a phase starts and when it
ends, and at each sample in between takes a reading for every phase
that is running. A phase's readings cover only time inside it, and
phases that run together each have their own. When the phase ends its
measures are written with the rest of its final metrics, before its
windows close.

Each measure is one gauge sample per activation:

| Kind | Families | Value | Least, greatest, mean |
|------|----------|-------|-----------------------|
| a share of time, or a rate | CPU, I/O, pressure, network, memory bandwidth, a process's or a group's CPU and I/O | the measure over exactly the phase, from the readings at its two ends | the least and greatest of the samples taken inside the phase; the mean is the value |
| a level | `sysmon_ram_util`, `sysmon_ram_util_cached`, `sysmon_storage_util`, `sysmon_proc_rss_bytes`, `sysmon_proc_threads`, `sysmon_cgroup_mem_bytes` | the reading at the phase's end | of the readings taken inside the phase |

The statistics are the gauge's window statistics
([SRD-42](42_windowed_metrics.md)), read as `F_min`, `F_max` and
`F_mean`. A phase shorter than `sysmon_interval` has its two end
readings and no sample between them: its value is exact and its
least and greatest are that value.

The families that record only the busiest subject
(`phase_sysmon_io_util`, `phase_sysmon_cpu_core_max`,
`phase_sysmon_storage_util`) record the busiest over the whole
phase.

### 11.2 Rules

- The param is `on` or `off`, and needs `sysmon`. It is `on` when not
  given: a session that measures its host has asked what its phases
  cost, and the phase's families are the ones a report and a system
  downstream read by `phase`. The cost is two readings of the host
  per phase. `off` is for a session with so many short phases that
  the series are not wanted.
- It adds nothing to the categories: a phase records what the
  session's sampler does.
- The session's own families are unchanged: `sysmon_…` holds the
  session's series and nothing of a phase's.
- A report designates the phase's family by its name
  (`avg(phase_sysmon_cpu_util)`, §10.1). It is a family of the phase,
  so it takes matchers and no sample mode, and `min`, `max` and `avg`
  read its window statistics as they do the session's. `rate` is
  refused for it as for the session's.
- A process or group that is not there when a phase starts or ends
  has no series for that phase (HM3). The session's reading has said
  it is missing; the phase's does not say it again.
- A phase that ends after the sampler has stopped, at session
  shutdown, has no host series.

