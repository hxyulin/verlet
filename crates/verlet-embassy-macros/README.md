# verlet-embassy-macros

The `#[task]` attribute of [`verlet-embassy`](../verlet-embassy). Depend on
`verlet-embassy` with its `macros` feature and use `verlet_embassy::task`.
That crate documents the arguments and the expansion.

The attribute emits paths into `verlet-embassy` and `embassy-executor`, so
it does not work on its own.
