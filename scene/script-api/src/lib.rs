//! The script host API over Tessera worlds: scenes of selected entities, checked field grants,
//! script-declared records and batch kernels over typed byte buffers, for `tessera-luau` modules.

#![forbid(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use tessera_ecs::World;
use tessera_ids::Entity;
use tessera_luau::mlua::{AppDataRef, Lua};
use tessera_luau::{Result, Script};

mod access;
mod bulk;
mod kernel;
mod records;
mod scene;
mod values;

pub use bulk::{Column, Detached, Field, PackedField};
pub use kernel::Kernel;
pub use scene::Scene;

/// Scenes and kernels of a [`Script`] over Tessera worlds.
pub trait SceneExt {
    /// Grant a fixed, ordered selection of live owners in one world.
    fn scene(&self, world: &World, entities: &[Entity]) -> Result<Scene>;

    /// Call a module's factory with the scoped API and pass the entire row list to its callback.
    fn call(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()>;

    /// Prepare a callback once and invoke it for every granted row in order.
    fn each(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()>;

    /// Bind a named batch function to the world from which its inputs will be drawn.
    fn kernel(&self, name: &str, world: &World) -> Result<Kernel<'_>>;
}

impl SceneExt for Script {
    fn scene(&self, world: &World, entities: &[Entity]) -> Result<Scene> {
        VmState::install(self.vm());
        Scene::new(self, world, entities)
    }

    fn call(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()> {
        self.run(|| scene.invoke(self, name, world, false))
    }

    fn each(&self, name: &str, world: &mut World, scene: &mut Scene) -> Result<()> {
        self.run(|| scene.invoke(self, name, world, true))
    }

    fn kernel(&self, name: &str, world: &World) -> Result<Kernel<'_>> {
        VmState::install(self.vm());
        Kernel::new(self, name, world)
    }
}

/// Scene numbering, VM identity and the kernel frame cache, kept in the VM's app data. Each
/// borrow is held only around host bookkeeping, never while guest code runs.
struct VmState {
    /// Distinguishes this VM's scenes from those of another VM.
    identity: Rc<()>,
    /// First number still available to a newly created scene.
    next: Cell<u64>,
    /// Optional exact kernel frames across all kernels using this VM.
    frames: RefCell<kernel::Frames>,
}

impl VmState {
    /// Install the state in a VM that has none, before anything borrows it.
    fn install(vm: &Lua) {
        if vm.app_data_ref::<Self>().is_none() {
            vm.set_app_data(Self {
                identity: Rc::new(()),
                next: Cell::new(1),
                frames: RefCell::default(),
            });
        }
    }

    /// The state of a VM, or `None` before its first scene or kernel.
    fn get(vm: &Lua) -> Option<AppDataRef<'_, Self>> {
        vm.app_data_ref()
    }

    /// The state of a VM that has a scene or kernel.
    fn of(vm: &Lua) -> AppDataRef<'_, Self> {
        Self::get(vm).expect("a scene or kernel installs the VM state")
    }
}
