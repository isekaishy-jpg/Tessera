# Tessera bench

`tessera-bench` prints release benchmark results. Every bench target that `tools/qualify` runs
reports through it, as a dev-dependency.

- `report(name, samples, limit, units)` prints the median and range against the limit and
  returns whether the median is within it.
- `observe(name, samples, units)` prints an ungated measurement.
- `ms(start)` gives the milliseconds elapsed since `start`.

Each measurement also prints the record `qualify|name|units|limit|samples`: samples in
measurement order and shortest round-trip form, limit `-` when ungated. Running a bench with
`--samples` also prints the raw samples. The measurement policy is in
[QUALIFICATION.md](../../tests/ecs-smoke/QUALIFICATION.md).
