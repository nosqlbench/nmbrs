# 118: Host Measurement — the Session Sampler and the Host Adapter

**Status:** §1–§8 IMPLEMENTED 2026-12-04. §9 is DESIGNED and NOT
BUILT: by decision of 2026-12-04 it waits until the release that
carries §1–§8 has been cut.

**Owner:** `nmbrs-runtime` (`sysmon`, `sysmon_params`) for the
sampler; `nmbrs-adapter-host` (layer L5, always linked) for the
adapter.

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
| `sysmon_interval` | `5` | seconds between samples; a fraction is accepted |
| `sysmon_membw_gbps` | none | the host's peak memory bandwidth in GB/s; required by `rambw` |
| `sysmon_procs` | none | processes to watch besides nmbrs: `name:pid` or `name:/path/to/pidfile`, comma separated |

- `sysmon=all` enables every category and requires every one.
- `sysmon=any` enables every category this host supports and logs one
  line for each it skipped. It stands alone: `any,cpu` is refused.
- A named category is required (HM2).
- A sampler param given without `sysmon` is refused: it would set a
  sampler that does not run.
- `sysmon_procs` without the `proc` category is refused, for the same
  reason.
- The params were `sysmon-interval` and `sysmon-membw-gbps` before
  2026-12-04. A hyphenated name cannot be a workload param, so they
  were renamed, and the old spelling is refused with the new name.

The sampler reads `/proc`, so it runs on Linux only. On another host a
named category is refused, and `sysmon=any` logs that nothing can be
sampled and the session runs without it.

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

Each window is also handed to the display observer, which shows the
five original categories in its status strip. The categories added
here are recorded and not yet displayed.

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
`measure` is a core op key. A later measurement is another field.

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

## 8. Open

- **Other platforms.** The sampler is Linux only. macOS has the same
  measures behind `host_statistics`, `sysctl` and `proc_pidinfo`; none
  is read yet.
- **Display.** The added categories are not in the status strip (§5).
- **Finding a process by name.** `sysmon_procs` takes a pid or a
  pidfile. Matching a command line is not offered: it has to say what
  it does when two processes match.
- **Other `host` measurements.** The sampler's subsystems read on
  demand are designed in §9. One file's size is a likely field after
  that.

## 9. Planned: the sampler's subsystems, read on demand

Not built (see Status). This section is the design to build from.

### 9.1 What stays where

The sampler stays a session service in `nmbrs-runtime`. It is not an
op: it runs for the whole session, across every phase, with no cycle
of its own; the session starts it from params, so it needs no change
to a workload; and the runtime hands its samples to the display, which
an adapter cannot do, because the runtime never depends on an adapter
([SRD-05](05_dependency_rules.md) D3).

The host adapter gains what the sampler cannot give: a reading at a
chosen point in a scenario, labelled with the phase it was taken in.

- **A cumulative counter at a phase boundary.** Read before a phase
  and after it, the difference is that phase's exact total: bytes
  written to a device, bytes sent on an interface, CPU time a server
  took, time stalled. The sampler records a rate per window, from
  which a phase's total can only be approximated.
- **A state at a moment.** Memory in use, space on each filesystem, a
  process's resident size, in the op's result for `capture:`.

A rate is not an on-demand reading: it needs a window between two
readings. Rates stay with the sampler, and the adapter publishes the
counters a rate is taken from.

### 9.2 The `read:` field

```yaml
phases:
  host_before:
    cycles: 1
    ops:
      counters:
        adapter: host
        read: [io, net, proc, pressure]
        procs: "server:/var/run/server.pid"
```

| Field | Default | Meaning |
|-------|---------|---------|
| `read` | | a list of the sampler's categories (§3), by the same names |
| `procs` | none | processes to read besides nmbrs, written as `sysmon_procs` is (§2); requires `proc` in `read:` |

- An op has exactly one of `dir:` and `read:`. An op with both or
  neither is refused when it is built. `label`, `missing` and
  `unreadable` belong to `dir:` and are refused beside `read:`.
- Every category named is required (HM2): one the host cannot supply
  fails the op's construction with the reason the sampler gives.
  There is no `any`; an op states what it reads.
- The categories are the sampler's, one list for both
  (`CATEGORY_NAMES`). No category is added or renamed for the op.
- Linux only, as the sampler is, until §8 "Other platforms" is done.
- The reads are a fixed, small set of `/proc` files (HM4), so the op
  does not need a blocking thread; `storage` calls statvfs once per
  mount and does take one (HM5).

### 9.3 The series

Each reading is published as gauges holding the value read, with the
labels of the phase the op ran in (§7), so two phases' readings are
two series. A counter's name ends in `_total`; its value is the
kernel's counter as read, counted from boot (or, for a process, from
its start), and means something only as a difference between two
readings.

| Family | Subject label | Category | Unit |
|--------|---------------|----------|------|
| `host_cpu_busy_seconds_total`, `host_cpu_seconds_total` | | cpu | seconds, summed over cores |
| `host_io_read_bytes_total`, `host_io_write_bytes_total` | `device` | io | bytes |
| `host_io_read_ops_total`, `host_io_write_ops_total` | `device` | io | ops |
| `host_io_busy_seconds_total` | `device` | io | seconds |
| `host_ram_total_bytes`, `host_ram_available_bytes`, `host_ram_free_bytes` | | ram | bytes |
| `host_membw_bytes_total` | | rambw | bytes |
| `host_storage_total_bytes`, `host_storage_available_bytes` | `mount` | storage | bytes |
| `host_net_rx_bytes_total`, `host_net_tx_bytes_total` | `iface` | net | bytes |
| `host_pressure_cpu_stall_seconds_total`, `host_pressure_mem_stall_seconds_total`, `host_pressure_io_stall_seconds_total` | | pressure | seconds |
| `host_pressure_mem_full_stall_seconds_total`, `host_pressure_io_full_stall_seconds_total` | | pressure | seconds |
| `host_proc_cpu_seconds_total` | `proc` | proc | seconds |
| `host_proc_read_bytes_total`, `host_proc_write_bytes_total` | `proc` | proc | bytes |
| `host_proc_rss_bytes`, `host_proc_threads` | `proc` | proc | bytes, count |

Where the sampler records only the busiest device and the fullest
mount, the op publishes every whole device and every writable mount:
a reading taken once has no reason to keep one. `rambw` here needs no
`sysmon_membw_gbps`; it publishes bytes, not a share of a peak.

The op's result is a mapping with one member per category read, each
holding the same values under the same names without the `host_`
prefix, keyed by subject where there is one. A process's member also
holds its `pid` and start time, so two readings of a name can be seen
to be of one process.

HM3 holds: a process that is not running, or a counter that cannot be
read, has no series and no member, and the op logs which.

### 9.4 One reader per subsystem

The functions that read and parse `/proc` and `/sys` move out of
`nmbrs-runtime/src/sysmon/` into a new crate, `nmbrs-host`, with no
dependency on another nmbrs crate. It holds:

- the readers and the counter types they return (`cpu`, `mem`, `disk`,
  `net`, `pressure`, `process`),
- the category names and each category's requirement check,
- `platform_supported()`, and
- the directory walk now in `nmbrs-adapter-host/src/du.rs`.

`nmbrs-runtime`'s sampler keeps the task, the differences between
windows, the gauges and the params, and calls `nmbrs-host` for each
reading. `nmbrs-adapter-host` keeps the op and its fields, and calls
the same functions. There is then one reader per subsystem, and the
platform work of §8 is done once, in that crate.

`nmbrs-host` is a new published crate at the bottom layer of
[SRD-05](05_dependency_rules.md), whose tables gain it when it is
built.

### 9.5 To settle when it is built

- **A phase's total in a report.** The two readings differ in their
  `phase` label, so their difference is taken across labels. Whether
  the query language's vector matching ([SRD-47](47_metricsql_streaming.md))
  already expresses that, or a report needs a form for "this family,
  phase B minus phase A", is to be checked first; it decides whether
  the counters are usable from a report as published.
- **A process that restarted between two readings.** Its counters
  start over and the difference is wrong. The result carries the pid
  and start time (§9.3); whether the series should too, as a label or
  a gauge, depends on the answer above.
