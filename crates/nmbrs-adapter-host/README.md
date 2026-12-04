# nmbrs-adapter-host

The `host` adapter for [nmbrs](https://crates.io/crates/nmbrs): an op that
measures the host when it runs. It has one measurement so far, the disk space a
directory takes, for a measurement that belongs at a chosen point in a scenario
and costs too much to repeat every few seconds. (Continuous host measures come
from the session sampler, `sysmon=`.)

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

The design is SRD-118 in the nmbrs repository (`docs/SRD/118_host_measurement.md`).
