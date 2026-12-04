# Compatibility corpus

Programs as they were written against Trine 0.9, frozen with what they printed and the hash of
every definition (`trine hash`) at the time. The test
`programs_written_against_0_9_still_compile_and_behave_the_same` holds every later compiler to
them: same output, same hashes. Don't edit these files to follow a language change; a change
that breaks one of them is a breaking change (COMPATIBILITY.md).

- `0.9/*.tr`: the examples and the tour as of 0.9 (`.out`: output, `.hash`: hashes).
- `0.9/names_09.tr`: `test`, `await`, `async`, `unsafe` used as names (fine in edition 0.9).
- `0.9/pkg/`: a package without an edition, a module with a function named `test`.
