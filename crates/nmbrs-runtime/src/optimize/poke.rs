// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The input a settle pulse positions on the objective kernel.

use polydat::Kernel;

/// How a settle pulse writes its ordinal into the objective kernel: at
/// the kernel's own input, the first of its coordinates, which are put
/// together. The input is found by its position and never by a name, so
/// a workload whose input is `turn` is pulsed as one whose input is
/// `cycle` is. A kernel with no coordinate has nothing to position, and
/// the pulse only invalidates its outputs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Poke {
    /// Every coordinate of the kernel, in order; the pulse writes the
    /// first and puts the others back as they stand.
    coordinates: Vec<String>,
}

impl Poke {
    /// The poke for `kernel`: its coordinates, or `None` when it has
    /// none.
    pub(crate) fn resolve(kernel: &dyn Kernel) -> Option<Self> {
        let coordinates: Vec<String> = kernel
            .input_names()
            .into_iter()
            .take(kernel.coord_count())
            .collect();
        (!coordinates.is_empty()).then_some(Self { coordinates })
    }

    /// Position `kernel`'s input at `pulse`, each other coordinate
    /// keeping the value it has.
    pub(crate) fn put(&self, kernel: &mut dyn Kernel, pulse: u64) {
        let mut put: Vec<u64> = self
            .coordinates
            .iter()
            .map(|name| {
                kernel
                    .input_value(name)
                    .and_then(|v| v.try_as_u64())
                    .unwrap_or(0)
            })
            .collect();
        put[0] = pulse;
        kernel.put_coordinates(&put);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kernel(source: &str) -> Box<dyn Kernel> {
        polydat::dsl::compile(source, &polydat::dsl::CompileOptions::default()).expect("compile")
    }

    #[test]
    fn the_input_is_poked_whatever_its_name() {
        for name in ["turn", "cycle", "lane"] {
            let mut k = kernel(&format!("input {name}: u64\ny := {name} + 1\n"));
            let poke = Poke::resolve(k.as_ref()).expect("a kernel with an input has a poke");
            poke.put(k.as_mut(), 41);
            assert_eq!(k.pull("y").as_u64(), 42, "{name}");
        }
    }

    #[test]
    fn an_inferred_input_is_poked_as_a_declared_one_is() {
        let mut k = kernel("y := turn + 1\n");
        let poke = Poke::resolve(k.as_ref()).expect("an inferred input is an input");
        poke.put(k.as_mut(), 6);
        assert_eq!(k.pull("y").as_u64(), 7);
    }

    #[test]
    fn an_extern_is_no_input_to_poke() {
        let k = kernel("extern gen: u64 = 0\ny := gen + 1\n");
        assert_eq!(Poke::resolve(k.as_ref()), None);
    }

    #[test]
    fn a_kernel_with_no_input_has_no_poke() {
        let k = kernel("y := 5.0\n");
        assert_eq!(Poke::resolve(k.as_ref()), None);
    }
}
