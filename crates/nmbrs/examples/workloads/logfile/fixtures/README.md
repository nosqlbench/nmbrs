# Fixture logs

Small, fixed log files the logfile examples in this directory read, so
those examples show rotation, line timestamps and resuming without a
server to write a log.

- `rotated/` is one log in three files, as numbered rotation leaves it:
  `app.log.2` is the oldest, `app.log.1` the next, and `app.log` the
  live file. It holds seven flush lines, two compaction lines and one
  error with a two-line stack trace.
- `misordered/` is a set whose names and timestamps disagree: `app.log.1`
  should be older than `app.log` and is stamped later.
- `nodes/` holds one unrotated log per node.

An example reaches them with `{workload_dir}`, the directory its own
file is in.
