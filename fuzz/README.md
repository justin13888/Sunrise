# fuzz

cargo-fuzz targets for the parsers and decoders that read untrusted input, with their committed
seeds in `seeds/`. It sits outside the Cargo workspace.

```bash
mise run fuzz-build                 # compile every target
mise run fuzz-smoke                 # run every target briefly against its seeds
mise run fuzz op_envelope 3600      # fuzz one target for an hour
```
