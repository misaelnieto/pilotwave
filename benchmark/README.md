# Memory benchmark: Rust workers vs minimal Python baselines (multi-wave)

Compares resident memory of the Rust wave workers against minimal Python
baselines while draining identical queues. Three waves:

| Wave | Tasks | Fixture | Python dep |
| --- | --- | --- | --- |
| email | 1000 (`tasks_1000.csv`) | none | stdlib + psycopg |
| image | 600 (100 per variation) | `fixtures/images/source.{png,jpg,webp}` (1920x1080) | Pillow |
| html | 100 | `fixtures/page.html` (~50 KB) | Obscura binary (subprocess) |

## Run

```bash
./benchmark/run_benchmark.sh            # all waves
WAVES=email ./benchmark/run_benchmark.sh
WAVES=image ./benchmark/run_benchmark.sh
WAVES=html OBSCURA_BIN=/path/to/obscura ./benchmark/run_benchmark.sh
```

Smoke (email only, 5 rows):

```bash
WAVES=email TASKS_CSV=benchmark/tasks_100.csv ./benchmark/run_benchmark.sh
```

Knobs: `IDLE_SECS`, `MAX_DRAIN_SECS`, `EMAIL_TASKS_CSV`, `IMAGE_TASKS_CSV`,
`HTML_TASKS_CSV`, `BENCH_DATABASE_URL`.

## Results

Per-wave CSVs under `benchmark/results/<wave>/{python,rust}.csv`, plus
`summary.txt`. Aggregate at `benchmark/results/summary.txt`.

## Caveats

- Email: 1000 tasks via fake SMTP AUTH path on port 1026.
- Image: fixture is 1920x1080 RGBA; 600 output files; Pillow baseline is
  approximate (memory comparison still valid).
- Html: Obscura runs as a subprocess; its memory is NOT included in either
  worker's RSS series. Obscura binary is a prerequisite (`OBSCURA_BIN`).
- Idle window = last 60 samples.
