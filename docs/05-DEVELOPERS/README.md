# Developer Guide

| Document                              | Description                                  |
| ------------------------------------- | -------------------------------------------- |
| [Getting Started](getting-started.md) | Local setup and the `just` recipes           |
| [CI and Build](ci-and-build.md)       | Wheels, target matrix and CI parity          |
| [Windows Development](windows.md)     | Building and testing on Windows (MSVC)       |

The runnable demo host lives in [`example/`](../../example/README.md): a
minimal Django app (Postgres) that enqueues one test task per wave
(`pilotwave.tasks.email`, `pilotwave.tasks.image_thumbnail`,
`pilotwave.tasks.html`) and shows queue depth plus each wave's worker
heartbeat.

Everything goes through `just`. Run `just --list` for the full recipe list.
The wave binaries are `pilotwave-email`, `pilotwave-image` and
`pilotwave-html`.
