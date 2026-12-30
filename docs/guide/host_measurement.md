# Measuring the host

A latency or a throughput means something only against the machine it
was measured on. nmbrs measures that machine in two ways, and both put
what they find in the session's metrics beside everything else. The
authoritative spec is **SRD-118**.

- The **session sampler** reads the host every few seconds for the
  whole run.
- The **host adapter** takes one measurement when its op runs. Use it
  for something to measure at a chosen point: how much disk a data
  directory takes before and after a load, or the host's counters
  before and after a phase, whose difference is that phase's exact
  total.

Both are read after a run with `nmbrs metrics query` and, more
usefully, in the session's **report**, where a phase names the host
measures that belong in its row. [Per phase, in a
report](#per-phase-in-a-report) is the place to start if that is what
you are after.

The sampler reads `/proc`, so it measures on Linux only.

## The sampler

Turn it on for a run:

```
$ nmbrs run workload=foo.yaml sysmon=any
```

or in the workload, so every run of it is sampled:

```yaml
params:
  sysmon: any
  sysmon_interval: 2
```

| Param | Default | Meaning |
|---|---|---|
| `sysmon` | off | `any`, `all`, or a comma list of categories |
| `sysmon_interval` | `5` | the time between samples; a bare number is seconds, and `500ms`, `2s`, `1m` are accepted |
| `sysmon_procs` | none | other processes to watch: `name:pid` or `name:/path/to/pidfile`, comma separated |
| `sysmon_membw_gbps` | none | the host's peak memory bandwidth in GB/s, for `rambw` |

`any` takes every category the host supports and logs which it left
out. A category you name is required: if the host cannot supply it the
session stops and says why. `all` names every one.

### Categories

| Category | Series | What it tells you |
|---|---|---|
| `cpu` | `sysmon_cpu_util`, `sysmon_cpu_core_p25` / `_p50` / `_p75`, `sysmon_cpu_core_max{core}` | Mean utilization, the per-core quartiles, and the hottest core. The median is the headroom signal: one pegged core on an idle host and a saturated host both show 1.0 on the hottest core. |
| `io` | `sysmon_io_util{device}`, `sysmon_io_read_bytes_per_s{device}`, `sysmon_io_write_bytes_per_s{device}`, `sysmon_io_read_ops_per_s{device}`, `sysmon_io_write_ops_per_s{device}` | How busy the busiest device is, and each whole device's throughput. |
| `ram` | `sysmon_ram_util`, `sysmon_ram_util_cached` | Memory committed, and memory touched including page cache. |
| `storage` | `sysmon_storage_util{mount}` | How full the fullest writable filesystem is. |
| `net` | `sysmon_net_rx_bytes_per_s{iface}`, `sysmon_net_tx_bytes_per_s{iface}` | Each interface's throughput. |
| `pressure` | `sysmon_pressure_cpu`, `sysmon_pressure_mem`, `sysmon_pressure_io`, `sysmon_pressure_mem_full`, `sysmon_pressure_io_full` | The share of time work was stalled waiting for the resource. Utilization says a resource is in use; pressure says something is waiting for it. Needs kernel 4.20 or later with PSI on. |
| `proc` | `sysmon_proc_cpu_cores{proc}`, `sysmon_proc_rss_bytes{proc}`, `sysmon_proc_threads{proc}`, `sysmon_proc_read_bytes_per_s{proc}`, `sysmon_proc_write_bytes_per_s{proc}` | nmbrs itself (`proc="nmbrs"`, always) and each process `sysmon_procs` names. CPU is in cores: 1.0 is one core kept busy. |
| `rambw` | `sysmon_rambw_util` | Memory bandwidth against `sysmon_membw_gbps`. Needs resctrl mounted; most virtual machines cannot. |
| `cgroup` | `sysmon_cgroup_cpu_cores{cgroup}`, `sysmon_cgroup_mem_bytes{cgroup}`, `sysmon_cgroup_io_read_bytes_per_s{cgroup,device}`, `sysmon_cgroup_io_write_bytes_per_s{cgroup,device}`, `sysmon_cgroup_io_read_ops_per_s{cgroup,device}`, `sysmon_cgroup_io_write_ops_per_s{cgroup,device}` | Each control group `sysmon_cgroups` names: a whole service, with its I/O divided by device. Needs the cgroup v2 hierarchy. |

Utilizations and pressures are fractions from 0 to 1.

### Watching the server under test

When the target runs on the same host, watch it by its pid or its
pidfile. A pidfile is read again at every sample, so a restart is
followed:

```
$ nmbrs run workload=foo.yaml sysmon=cpu,io,proc \
    sysmon_procs=server:/var/run/server.pid
```

The I/O series of a process owned by another user are not readable
and are left out; its CPU, memory and thread series are still there.

A **control group** is the better handle when the server runs as a
service or in a container. It covers every process of the service,
outlasts a restart, needs no privilege, and divides the service's I/O
by device, so you can tell the server's writes to the data volume from
nmbrs reading its dataset off the same volume:

```
$ nmbrs run workload=foo.yaml sysmon=cpu,io,cgroup \
    sysmon_cgroups=node:system.slice/db.service
```

The path is the group's directory under `/sys/fs/cgroup`. For a
systemd service, `systemctl show -p ControlGroup db.service` prints
it. Nothing is watched unless you name it: nmbrs's own group is
usually a login session it shares with other programs.

### Reading the series

After a run:

```
$ nmbrs metrics query sysmon_cpu_util
$ nmbrs metrics query sysmon_proc_cpu_cores
$ nmbrs metrics query sysmon_io_write_bytes_per_s --all-samples
```

During a run, any phase can read one, since the series belong to the
session and not to a phase. A guard on a load:

```yaml
phases:
  load:
    stop_when:
      - when: "metric('sysmon_pressure_io', 'value') > 0.25"
      - when: "metric('sysmon_proc_rss_bytes, proc=nmbrs', 'value') > 8e9"
```

A guard reacts within one reporting interval of the sample.

### Over one phase

With the sampler on, each phase records the host's measures over
itself:

```
$ nmbrs run workload=foo.yaml sysmon=cpu,io,cgroup \
    sysmon_cgroups=node:system.slice/db.service
$ nmbrs metrics query 'phase_sysmon_cpu_util{phase="load"}'
$ nmbrs metrics query 'phase_sysmon_cgroup_io_write_bytes_per_s_max{phase="compaction",cgroup="node"}'
```

The sampler reads the host when a phase starts and when it ends, and
the phase gets its own series with its own labels, sweep labels
included. Their families are the sampler's with `phase_` in front. Anything that reads the session's metrics, a report, a
dashboard, another system the metrics are pushed to, selects them by
`phase` like the phase's latency. For a rate or a share of time the
value is over exactly the phase; for a level such as memory it is the
reading at the phase's end. `_min`, `_max` and `_mean` give the
extremes and mean of the samples taken inside the phase.

The two sets of names are apart on purpose. `sysmon_cpu_util` is the
host over the whole session and `phase_sysmon_cpu_util` the host over
one phase; neither is to be added to the other, and a query or a
dashboard over one family never mixes the two.

`sysmon_phases=off` turns the phase's families off, for a session
with more short phases than it wants series for. For a session
recorded that way, or by a release before 0.7.4, there are only the
session's families, which have no `phase` label, so
`sysmon_cpu_util{phase="load"}` finds nothing. To read one over a
phase then, say which of its samples count toward the phase:

```
$ nmbrs metrics query sysmon_cpu_util --phase load --phase-samples overlapping
$ nmbrs metrics query sysmon_cpu_util --phase-samples nearest
```

| `--phase-samples` | Samples that count toward the phase |
|---|---|
| `overlapping` | every sample whose window shares any time with the phase |
| `within` | only samples whose window lies wholly inside the phase |
| `nearest` | one: the last taken inside the phase, or the closest outside it |
| `closing` | one: the first taken at or after the phase ended |

Without `--phase`, every phase is read and each comes back as its own
series. The flags stand for a matcher you can also write yourself,
anywhere a query is written:

```
sysmon_proc_rss_bytes{proc="node", phase="load", phase_samples="closing"}
```

Two things to know about what you get:

- **The store writes each host series about as often as the sampler
  reads**: at the metrics cadence nearest above `sysmon_interval`
  (every 10 seconds at the default interval of 5, every second at an
  interval of a second or less), and once more when the session ends.
  A phase shorter than that is read from the stored sample that
  covers it, which `within` will not find; lower `sysmon_interval` to
  read short phases `within`.
- **Nothing the sampler read in between is lost.** A stored sample's
  value is the last reading of its window, and with it are the
  least, the greatest and the mean of every reading in them, under
  the family's name with `_min`, `_max` or `_mean` added:
  `sysmon_pressure_io_max`, `sysmon_cpu_util_mean`. A report's `min`,
  `max` and `avg` of a host measure use these for you. What a sample
  cannot tell you is when within its window a peak was.
- This reads a finished session's store. A `stop_when:` during the run
  cannot use it.

## Measuring a directory

The `host` adapter's `dir:` op walks a directory when it runs and
reports what it holds, counted the way `du` counts. Put it in a
one-cycle phase where you want the measurement:

```yaml
scenarios:
  default: [size_before, load, size_after]

phases:
  size_before:
    cycles: 1
    ops:
      size:
        adapter: host
        dir: "{data_dir}"
        label: data

  size_after:
    cycles: 1
    ops:
      size:
        adapter: host
        dir: "{data_dir}"
        label: data
```

Each measurement is published as gauges labelled with `label:` and
with the phase it ran in, so the two are separate series:

```
$ nmbrs metrics query host_dir_bytes
host_dir_bytes{dir="data",phase="size_before",…} = 4096
host_dir_bytes{dir="data",phase="size_after",…}  = 212992
```

| Series | Meaning |
|---|---|
| `host_dir_bytes` | space allocated on disk |
| `host_dir_apparent_bytes` | the sum of the files' lengths |
| `host_dir_files` | entries that are not directories |
| `host_dir_unreadable` | entries left out under `unreadable: skip` |
| `host_dir_fs_total_bytes`, `host_dir_fs_available_bytes` | the filesystem the directory is on |

The op's result holds the same numbers (`bytes`, `apparent_bytes`,
`files`, `dirs`, `unreadable`, `fs_total_bytes`,
`fs_available_bytes`, `elapsed_ns`), so `capture:` can take one into
the phase:

```yaml
        capture:
          data_bytes: "/bytes"
```

| Field | Default | Meaning |
|---|---|---|
| `dir` | required | the directory to measure |
| `label` | the op's name | the `dir` label on the series |
| `missing` | `error` | `zero` reports an empty directory when it is not there yet |
| `unreadable` | `error` | `skip` leaves out and counts entries you may not read |

Things to know:

- Hard links are counted once and symbolic links are not followed.
- A directory being written to is measured over the time the walk
  takes, not at one instant. Files deleted during the walk are left
  out.
- The walk costs time in proportion to the number of entries.
  `elapsed_ns` in the result says how long it took.

## Reading the host's counters

The sampler's series are rates. For what one phase cost in total, the
`host` adapter's `read:` op reads the counters those rates come from,
at a point you choose:

```yaml
scenarios:
  default: [host_before, load, host_after]

phases:
  host_before:
    cycles: 1
    ops:
      counters:
        adapter: host
        read: [io, proc, cgroup]
        procs: "node:/var/run/node.pid"
        cgroups: "node:system.slice/db.service"
  # host_after is the same op in another one-cycle phase
```

`read:` takes the sampler's category names. Each reading is published
as `host_*` series labelled with the phase it was taken in. A series
whose name ends `_total` is a counter as it stood (bytes written
since boot, CPU seconds since the process started), so the number to
look at is the difference between two readings:

```
$ nmbrs metrics query \
    'host_io_write_bytes_total{phase="host_after"} - ignoring(phase) host_io_write_bytes_total{phase="host_before"}'
```

| Category | Series |
|---|---|
| `cpu` | `host_cpu_busy_seconds_total`, `host_cpu_seconds_total` |
| `io` | `host_io_read_bytes_total{device}`, `host_io_write_bytes_total{device}`, `host_io_read_ops_total{device}`, `host_io_write_ops_total{device}`, `host_io_busy_seconds_total{device}` |
| `ram` | `host_ram_total_bytes`, `host_ram_available_bytes`, `host_ram_free_bytes` |
| `rambw` | `host_rambw_bytes_total` |
| `storage` | `host_storage_total_bytes{mount}`, `host_storage_available_bytes{mount}` |
| `net` | `host_net_rx_bytes_total{iface}`, `host_net_tx_bytes_total{iface}` |
| `pressure` | `host_pressure_cpu_seconds_total`, `host_pressure_mem_seconds_total`, `host_pressure_io_seconds_total`, and `_full_` for memory and I/O |
| `proc` | `host_proc_cpu_seconds_total{proc}`, `host_proc_read_bytes_total{proc}`, `host_proc_write_bytes_total{proc}`, `host_proc_rss_bytes{proc}`, `host_proc_threads{proc}`, `host_proc_pid{proc}` |
| `cgroup` | `host_cgroup_cpu_seconds_total{cgroup}`, `host_cgroup_mem_bytes{cgroup}`, `host_cgroup_io_read_bytes_total{cgroup,device}`, `host_cgroup_io_write_bytes_total{cgroup,device}`, and the same for ops |

An op has either `dir:` or `read:`, not both; write two ops in the
phase to take both measurements. A category the host cannot supply
fails the op when the workload is read, before anything runs.

If a watched process restarts between the two readings, its counters
start again and the difference is wrong. `host_proc_pid` is there so
you can see it: both readings should show one pid. A control group's
counters do not have this problem.

## Per phase, in a report

Every run writes a report into its session directory. Host measures
get into it in two ways.

### The sampler's measures as a phase's columns

A phase lists the measures that belong in its row under
`key_metrics:`, as `column: agg(family)`. Designate the phase's own
families, `phase_sysmon_…`:

```yaml
params:
  sysmon: cpu,ram,io,pressure,cgroup
  sysmon_cgroups: node:system.slice/db.service

phases:
  load:
    key_metrics:
      rows:        last(result_success)
      cpu:         avg(phase_sysmon_cpu_util)
      io_stalled:  max(phase_sysmon_pressure_io)
      node_cores:  avg(phase_sysmon_cgroup_cpu_cores{cgroup="node"})
      node_writes: avg(phase_sysmon_cgroup_io_write_bytes_per_s{cgroup="node",device="md0"})
  compaction:
    key_metrics:
      cpu:         avg(phase_sysmon_cpu_util)
      node_cores:  avg(phase_sysmon_cgroup_cpu_cores{cgroup="node"})
      ram_after:   last(sysmon_ram_util, closing)
```

The table of phases in the report then has those columns, each filled
in the rows of the phases that asked for it (the values here are made
up, to show the shape):

```
| phase      | count | … | rows | cpu  | io_stalled | node_cores | node_writes | ram_after |
| load       |  …    |   | …    | 0.61 | 0.08       | 11.4       | 312M        | -         |
| compaction |  …    |   | -    | 0.34 | -          | 6.2        | -           | 0.71      |
```

- **Matchers** in braces after the family pick among its series.
  Without them the aggregate runs over every device, process or group
  the family has.
- **A sample mode** after a comma is for a session family
  (`sysmon_…`, as `ram_after` above), which is read over the phase by
  its samples' times. It is one of the four above, and `overlapping`
  when left out. A phase's own family takes none.
- `min`, `max` and `avg` of a host family are over every reading the
  sampler took, not only the last reading of each stored sample.
- The aggregates are `min`, `max`, `avg`, `last`, `first`, `median`,
  `stddev`, `sum`, `count` and `delta`. `rate` is not for a sampler
  family: it is a level, or a rate already.
- The phase does not turn the sampler on. `sysmon` in `params:` or on
  the command line does.
- A `phase_sysmon_…` column is exact at the phase's edges. Under
  `sysmon_phases=off` those families do not exist and the column is
  empty; designate the session's `sysmon_…` family instead.
- `nmbrs report synth workload=<file>` prints the report that will be
  made, queries and all, without running anything.

### A phase's totals from two readings

Put a `read:` op before the phase and another after it, and write a
`report:` table that subtracts one from the other:

```yaml
report:
  load_totals: |
    table load_totals:
      group_by: device
      label "load — what it wrote, by device"
      column written:
        query: host_cgroup_io_write_bytes_total{phase="host_after",cgroup="node"} - ignoring(phase) host_cgroup_io_write_bytes_total{phase="host_before",cgroup="node"}
        note: bytes the node wrote
```

A workload with a `report:` block renders that block and not the
table of phases; `nmbrs report synth` prints the synthesized one if
you want to paste both in.

## Examples

`crates/nmbrs/examples/workloads/host/`:

- `phase_host_report.yaml`: three phases, each with host measures in
  its report row.
- `phase_totals_report.yaml`: counters read before and after a load,
  and a report of the differences. Linux only.
- `dir_growth.yaml`: a directory measured before and after a load.
- `sysmon_guard.yaml`: the sampler turned on by the workload, and a
  phase guarded by a host measure.
