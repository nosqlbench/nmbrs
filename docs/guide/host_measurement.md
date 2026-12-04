# Measuring the host

A latency or a throughput means something only against the machine it
was measured on. nmbrs measures that machine in two ways, and both put
what they find in the session's metrics beside everything else. The
authoritative spec is **SRD-118**.

- The **session sampler** reads the host every few seconds for the
  whole run.
- The **host adapter** takes one measurement when its op runs. Use it
  for something to measure at a chosen point, such as how much disk a
  data directory takes before and after a load.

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
| `sysmon_interval` | `5` | seconds between samples |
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

## Examples

`crates/nmbrs/examples/workloads/host/`:

- `dir_growth.yaml`: a directory measured before and after a load.
- `sysmon_guard.yaml`: the sampler turned on by the workload, and a
  phase guarded by a host measure.
