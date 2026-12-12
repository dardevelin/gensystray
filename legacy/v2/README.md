# gensystray 2 (C)

The C code of gensystray 2.6.0, kept unchanged for reference while gensystray 3 (Rust, in the
repository root) is in pre-release. The released v2 and its fixes live on the `master` branch and in
the AUR package `gensystray`.

Build it here with the original Makefile (GTK 3 and the `deps/` submodules):

```sh
git submodule update --init --recursive
make -C legacy/v2
```

The original manual is the v2 README on `master`. Older notes: [SECURITY_AUDIT.md](SECURITY_AUDIT.md),
[TODO.md](TODO.md), and the Valgrind container in [debug/](debug/).
