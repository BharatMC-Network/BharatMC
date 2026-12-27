use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::block::entities::hopper::HopperBlockEntity;
use crate::entity::{Entity, player::Player};
use pumpkin_data::translation;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

use super::container::{self, MinecartInventory};

#[derive(Clone)]
pub(super) struct HopperMinecart {
    enabled: Arc<AtomicBool>,
    inventory: Arc<MinecartInventory>,
}

impl HopperMinecart {
    pub(super) fn new() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(true)),
            inventory: Arc::new(MinecartInventory::new(5)),
        }
    }

    pub(super) const fn inventory(&self) -> &Arc<MinecartInventory> {
        &self.inventory
    }

    pub(super) fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub(super) fn tick(&self, entity: &Entity) {
        if !self.enabled.load(Ordering::Relaxed) || !entity.is_alive() {
            return;
        }

        let world = entity.world.load();
        let pos = entity.pos.load();
        let source_pos = BlockPos::floored(pos.x, pos.y + 1.5, pos.z);
        let inventory = &self.inventory;
        let cart_box = entity.bounding_box.load().expand(0.25, 0.0, 0.25);

        if let Some(source) = HopperBlockEntity::get_container_at_coords(
            &world,
            &source_pos,
            pos.x,
            pos.y + 1.5,
            pos.z,
        ) {
            if HopperBlockEntity::try_take_from_source_with_event(
                &world,
                source_pos,
                entity.block_pos.load(),
                inventory.as_ref(),
                source.as_ref(),
            ) {
                return;
            }
        } else {
            // `Hopper.SUCK_AABB` around the cart; never blocked, the cart isn't grid aligned.
            let suction_box = BoundingBox::new(
                Vector3::new(pos.x - 0.5, pos.y + 0.6875, pos.z - 0.5),
                Vector3::new(pos.x + 0.5, pos.y + 2.0, pos.z + 0.5),
            );
            if Self::pick_up_item_internal(&world, inventory, &suction_box) {
                return;
            }
        }
        // Vanilla `MinecartHopper.suckInItems` falls back to its own box either way.
        Self::pick_up_item_internal(&world, inventory, &cart_box);
    }

    fn pick_up_item_internal(
        world: &Arc<crate::world::World>,
        inventory: &Arc<MinecartInventory>,
        search_box: &BoundingBox,
    ) -> bool {
        for entity in world.get_entities_at_box(search_box) {
            if !entity.get_entity().is_alive() {
                continue;
            }
            let Some(item) = entity.get_item_entity() else {
                continue;
            };
            if HopperBlockEntity::pickup_item_entity(inventory.as_ref(), item) {
                return true;
            }
        }
        false
    }

    pub(super) fn interact(&self, entity: &crate::entity::Entity, player: &Arc<Player>) -> bool {
        container::open(
            entity,
            player,
            &self.inventory,
            TextComponent::translate_cross(
                translation::java::ENTITY_MINECRAFT_HOPPER_MINECART,
                translation::bedrock::ENTITY_HOPPER_MINECART_NAME,
                [],
            ),
            true,
        )
    }

    pub(super) fn write_nbt(&self, nbt: &mut NbtCompound) {
        self.inventory.write_nbt(nbt);
        nbt.put_bool("Enabled", self.enabled.load(Ordering::Relaxed));
    }

    pub(super) fn read_nbt(&self, nbt: &NbtCompound) {
        self.inventory.read_nbt(nbt);
        self.enabled
            .store(nbt.get_bool("Enabled").unwrap_or(true), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::HopperMinecart;
    use crate::block::entities::chest::ChestBlockEntity;
    use crate::entity::Entity;
    use crate::plugin::api::events::inventory::inventory_move_item::InventoryMoveItemEvent;
    use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
    use crate::server::Server;
    use crate::test_support::TestServer;
    use pumpkin_data::Block;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_inventory::Inventory;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;
    use pumpkin_world::world::BlockFlags;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[test]
    fn hopper_minecart_inventory_has_five_slots() {
        assert_eq!(HopperMinecart::new().inventory.size(), 5);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hopper_minecart_fires_and_honors_inventory_move_item_event() {
        struct MoveListener {
            cancel: AtomicBool,
            calls: AtomicUsize,
            recorded: Mutex<Option<(BlockPos, BlockPos, String, u32)>>,
        }

        impl EventRwHandler<InventoryMoveItemEvent> for MoveListener {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut InventoryMoveItemEvent,
            ) -> BoxFuture<'a, ()> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                *self
                    .recorded
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((
                    event.source_pos,
                    event.target_pos,
                    event.item_id.clone(),
                    event.item_amount,
                ));
                if self.cancel.load(Ordering::Relaxed) {
                    event.cancelled = true;
                }
                Box::pin(std::future::ready(()))
            }
        }

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let chest_pos = BlockPos::new(2, 65, 2);
        let cart_block_pos = BlockPos::new(2, 64, 2);
        world.set_block_state(
            &chest_pos,
            Block::CHEST.default_state.id,
            BlockFlags::empty(),
        );
        let chest = Arc::new(ChestBlockEntity::new(chest_pos));
        chest.set_stack(0, ItemStack::new(2, &Item::DIAMOND));
        world.add_block_entity(chest.clone());

        let listener = Arc::new(MoveListener {
            cancel: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
            recorded: Mutex::new(None),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);

        let entity = Entity::new(
            world,
            Vector3::new(2.5, 64.0625, 2.5),
            &EntityType::HOPPER_MINECART,
        );
        let minecart = HopperMinecart::new();

        // Cancelled event must keep the item in the chest.
        minecart.tick(&entity);
        assert_eq!(listener.calls.load(Ordering::Relaxed), 1);
        assert_eq!(chest.get_stack(0).item_count, 2);
        assert!(minecart.inventory().is_empty());

        // Allowing the event transfers one item and records the expected endpoints.
        listener.cancel.store(false, Ordering::Relaxed);
        minecart.tick(&entity);
        assert_eq!(listener.calls.load(Ordering::Relaxed), 2);
        assert_eq!(chest.get_stack(0).item_count, 1);
        assert_eq!(minecart.inventory().get_stack(0).item_count, 1);
        let recorded = listener
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(
            recorded,
            Some((chest_pos, cart_block_pos, "diamond".to_string(), 1))
        );
    }
}
