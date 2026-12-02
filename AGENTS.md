# Working in nmbrs: read this first

This file is for an agent working in this repository. It says where
the system's design is written down, and what to read before
concluding that something nmbrs depends on is missing.

## Where nmbrs's design is

- `docs/SYSREF.md` is the entry point. Read it, then the SRD it
  points to, before proposing a change.
- `docs/SRD/` holds the design records. They are authoritative: when
  code and an SRD disagree, say so before changing either.

## polydat is where data and scopes are solved

nmbrs does not shape data or wire scopes itself. polydat does: its
grammar, its scope model and its node library are the mechanism. A
requirement about values, constants, per-cycle data or scopes is
usually met by writing the bindings differently, not by a new
capability in polydat or a workaround in nmbrs.

**Before asking polydat for a capability, or designing around a
supposed gap, read polydat's documentation.** It ships inside the
published crate, so it is on disk wherever the crate has been fetched:

```text
~/.cargo/registry/src/index.crates.io-*/polydat-<version>/
```

Use the version in this workspace's `Cargo.lock`. In that package:

| Read | For |
|---|---|
| `AGENTS.md` (from 0.12.0) | which document answers which question |
| `docs/guides/host_questions.md` and `examples/host_questions.rs` (from 0.12.0) | scope questions, answered with running programs |
| `docs/design/scope_model.md` §3 to §5 | input lifecycle classes, what a parent gives a child, visibility and shadowing |
| `docs/design/wire_materialization.md` | how a value crosses a scope boundary: the read invariant and the five materialization forms |
| `docs/design/evaluation_model.md`, "Const Binding Contract" | when a `const` is evaluated and what it holds |
| `docs/design/native_scope_trees.md` | binding a child kernel under a parent on any engine |
| `docs/design/polydat_grammar.md` | the grammar: externs, types, the `const` and `shared` modifiers |
| `docs/design/type_system.md` | port types, including the dataset types |
| `docs/reference/nodes.md` | every node |
| `docs/guides/embedding.md` | how a host uses polydat |

The same applies to vectordata, which nmbrs reaches only through
polydat: its repository's `docs/sysref/` and `docs/design/` say what a
dataset guarantees and how records and predicates are read.

### The scope rule

- A `const` is copied by value into a child's input of the same name
  when the child is bound.
- A per-cycle value reaches a child through a cell, and holds nothing
  until the parent computes it.
- A child that declares a name owns it for its subtree.
- So a scope that needs a fact at construction takes the constant
  across the boundary and makes the per-cycle value itself.

### What this means in nmbrs

An op that declares `bindings:`, `result:` or `evaluations:` has a
scope of its own, below its phase's. A fact its dispenser needs before the first
cycle must be a constant in that scope.

The case that prompted this file (SRD-115): a `fragment` stands for a
predicate or record of one of a closed set of *forms*, and the CQL
adapter prepares a statement per form at construction. The forms are
a constant; the fragment is per-cycle. So the forms are declared once
above, and the op's own `bindings:` make the fragment from them:

```yaml
bindings: |
  const forms := predicate_forms("{dataset}:{profile}")
phases:
  probe:
    bindings: |
      cursor q = range(0, query_count(prebuffered))
    ops:
      select:
        bindings: |
          predicate := predicate_at(forms, q)
        prepared: |
          SELECT key FROM {keyspace}.{table} WHERE {predicate} ...
        evaluations: ...
```

A fragment declared in the phase's bindings and used by such an op
arrives as a per-cycle value with no forms behind it, and is refused
when the op is built, with this instruction.

A batched op is the other way round. It reads each row of a batch by
moving its own cursor, so its per-cycle values, a fragment included,
are bound at the phase, and the op takes no `bindings:`, `result:` or
`evaluations:` of its own. A batched op that binds a value its phase
supplies one cycle at a time is refused when it is built.

nmbrs's side of the boundary:

- `docs/SRD/13c_polydat_scope_model.md`, `13d_op_template_scope.md`,
  `13e_scope_as_module.md`, `13f_cross_scope_wire_materialization.md`:
  how nmbrs's scopes map onto polydat's.
- `docs/SRD/18b_scenario_tree_and_scheduler.md`: one scope per node of
  the scenario tree.
- `docs/SRD/68_dispenser_owned_polydat_context.md`: the kernel a
  dispenser is built from and reads through.
- `docs/SRD/115_predicated_vector_search.md`: fragments, forms and the
  CQL adapter's use of them.

## Before sending a request to polydat or vectordata

Changes to polydat and vectordata are requested of those projects, not
made from here. A request must contain:

1. The documents and sections you read.
2. The two smallest programs, parent and child, that show what cannot
   be done.
3. The kernel calls you made on them, and what each returned.
4. What you tried with the existing grammar, scope forms and nodes.

If you cannot fill in all four, you have not yet established that
something is missing.
