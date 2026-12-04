# nmbrs-adapter-host

The `host` adapter for [nmbrs](https://crates.io/crates/nmbrs): an op that
measures the host when it runs, for a measurement that belongs at a chosen
point in a scenario. (Continuous host measures come from the session sampler,
`sysmon=`.) An op takes one of two measurements:

- `dir:`, the disk space a directory takes, which costs too much to repeat
  every few seconds;
- `read:`, the host's counters (CPU time, bytes written per device, per
  process, per control group), whose difference between two readings is what
  happened between them.

## A directory's size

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
```

| Field | Default | Meaning |
| --- | --- | --- |
| `dir` | required | the directory to measure |
| `label` | the op's name | the `dir` label on the op's series |
| `missing` | `error` | `zero` reports an empty directory when it is not there |
| `unreadable` | `error` | `skip` leaves out and counts entries that may not be examined |

The walk counts as `du` counts: `bytes` is the space allocated on disk,
`apparent_bytes` the sum of the files' lengths; a file with several hard links
is counted once, and a symbolic link is never followed. It runs on a blocking
thread, so the op's fiber waits without holding a worker.

The result is a mapping (`path`, `bytes`, `apparent_bytes`, `files`, `dirs`,
`unreadable`, `fs_total_bytes`, `fs_available_bytes`, `elapsed_ns`) for
`capture:`. The last measurement is also published as gauges
(`host_dir_bytes`, `host_dir_apparent_bytes`, `host_dir_files`,
`host_dir_unreadable`, `host_dir_fs_total_bytes`,
`host_dir_fs_available_bytes`) labelled `dir=<label>` and with the phase the op
ran in, so a measurement before a load and one after it are two series.

## The host's counters

```yaml
phases:
  host_before:
    cycles: 1
    ops:
      counters:
        adapter: host
        read: [io, proc, cgroup]
        procs: "node:/var/run/node.pid"
        cgroups: "node:system.slice/db.service"
```

| Field | Default | Meaning |
| --- | --- | --- |
| `read` | required | categories to read: `cpu`, `io`, `ram`, `rambw`, `storage`, `net`, `pressure`, `proc`, `cgroup` |
| `procs` | none | processes besides nmbrs, as `name:pid` or `name:/path/to/pidfile`; needs `proc` |
| `cgroups` | none | control groups, as `name:path` under `/sys/fs/cgroup`; needed by `cgroup` |

Each reading is published as `host_*` gauges labelled with its subject
(`device`, `iface`, `mount`, `proc`, `cgroup`) and with the phase the op ran
in. A family that ends `_total` is a kernel counter as it stood; subtract the
reading before a phase from the one after it for that phase's total:

```
host_io_write_bytes_total{phase="host_after"} - ignoring(phase) host_io_write_bytes_total{phase="host_before"}
```

A category the host cannot supply fails the op when the workload is read.
`read:` reads `/proc`, so it runs on Linux only.

The host itself is read by the `nmbrs-host` crate. The design is SRD-118 in
the nmbrs repository (`docs/SRD/118_host_measurement.md`).
