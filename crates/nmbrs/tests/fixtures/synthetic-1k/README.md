# synthetic-1k (interim copy)

A fully synthetic vector dataset: 1,000 base vectors and 100 queries of
128 dimensions, a `default` profile, and twelve `label_00` … `label_11`
partition profiles, each with its own ground truth. Nothing in it comes
from a real corpus.

The gate's workload checks (`tests/example_workload_cases.rs`) give each
`nmbrs check` a catalog that names this directory `example`, the
placeholder dataset the vector suite workloads default to. That lets
every suite scenario be dry-run (SRD-126) on a machine with no dataset
catalog.

## Where it came from

It is the output of the vectordata project's own recipe
(`crates/veks/tests/fixtures/synthetic-1k/dataset.yaml`, at vectordata
5.0.0), produced by `veks run dataset.yaml` in a scratch directory on
2026-12-16. Kept here: `dataset.yaml` and `profiles/`, without the
`.mref` sidecars, the cache and the run logs. nmbrs does not produce
datasets; do not edit these files. To refresh, run the recipe again with
veks and copy the same subset.

## This copy is temporary

vectordata has been asked to embed this dataset as a fixture beside its
`predicated` one, reachable through polydat's `vectordata-fixtures`
feature. When a release carries it:

1. write the fixture from polydat in `tests/example_workload_cases.rs`,
   as the predicated one is written there;
2. delete this directory and the `exclude` entry for it in
   `crates/nmbrs/Cargo.toml`.

Per-label profiles hold fewer base vectors (about 80) than the ground
truth depth of 100. Their truth rows keep the full width and are padded
with `-1`, which is "no neighbor", never a row ordinal. Each label
profile also has its own, smaller query set. Assert properties of the
data, never particular rows.
