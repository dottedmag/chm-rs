# Changing the library

## CHMLib parity tests

The parity tests use the published `chmlib-sys` crate, which builds its bundled
CHMLib C sources. Run them with a C compiler installed.

```sh
cargo test -p chm-rs-parity
```
