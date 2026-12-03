# Tessera reflect macros

`tessera-reflect-macros` is the proc-macro crate behind `#[derive(Reflect)]`. Use the derive
through `tessera_reflect::Reflect` or `tessera_ecs::Reflect`; never depend on this crate
directly. It is separate because a proc-macro crate can export nothing but macros.

The generated code names `tessera_reflect` when the expanding crate depends on it, and otherwise
`tessera_ecs` and its `reflect` module, so a game crate that depends only on the ECS still
derives `Reflect`. Renamed dependencies are followed.
