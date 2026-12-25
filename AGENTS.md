# Working on k0

- Run builds and tests through `tools/scratch.sh`. It copies the working tree to
  a temporary directory and deletes it when the command ends:
  `tools/scratch.sh make BOARD=mocha host-test`.
- Save a result with `--keep`: `tools/scratch.sh --keep out/mocha/k0.bin make BOARD=mocha`.
  It goes to `out/kept/` and replaces the previous one with the same name.
- Do not create task directories in `out/` or copy the sources there.
