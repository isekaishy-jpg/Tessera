# Tessera ECS macros

`tessera-ecs-macros` is the proc-macro crate behind `#[derive(Component)]`. Use the derive
through `tessera_ecs::Component`; never depend on this crate directly. It is separate because a
proc-macro crate can export nothing but macros.

`#[component(storage = "sparse")]` or `"toggle"` selects the storage policy, and
`#[component(reflect)]` enrolls the component's `Reflect` schema on first insertion. The
`Reflect` derive lives in `tessera-reflect-macros`.
