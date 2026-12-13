use std::collections::{BTreeMap, HashMap};
use std::io;

use sonoro_common::fs::FileSystem;
use sonoro_gamesv_fs::inventory_info::InventoryInfo;
use sonoro_proto::enums::{PlayerAttrKey, PlayerAttrType};
use sonoro_proto::pb::{
    NormalItem as PbNormalItem, NormalItemRemoveNotify, NormalItemUpdateNotify, PlayerAttr,
    PlayerAttrNotify, PlayerAttrValueOneof,
};

use crate::component::comp_util;
use crate::component::player::{PlayerBasicComponent, PlayerInventoryComponent};
use crate::helpers::energy;
use crate::sink::PushSink;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostItem {
    pub id: i32,
    pub count: i32,
}

pub fn append_int_map(list: &mut Vec<CostItem>, consume_map: &BTreeMap<i32, i32>) {
    for (&id, &count) in consume_map {
        if id > 0 && count > 0 {
            list.push(CostItem { id, count });
        }
    }
}

pub fn has_costs(
    basic_comp: &PlayerBasicComponent,
    inventory_comp: &PlayerInventoryComponent,
    costs: &[CostItem],
) -> bool {
    let mut totals: HashMap<i32, i64> = HashMap::new();
    for entry in costs {
        if entry.id <= 0 || entry.count <= 0 {
            continue;
        }
        *totals.entry(entry.id).or_default() += i64::from(entry.count);
    }

    for (id, needed) in totals {
        let owned = match id {
            2 => i64::from(basic_comp.info.attributes.coin),
            3 => i64::from(basic_comp.info.attributes.rare_coin),
            4 => i64::from(basic_comp.info.attributes.cash_coin),
            5 => {
                let mut tmp = basic_comp.info.clone();
                energy::sync_energy_info(&mut tmp, energy::now_seconds());
                i64::from(tmp.energy_count)
            }
            6 => {
                let mut tmp = basic_comp.info.clone();
                energy::sync_energy_info(&mut tmp, energy::now_seconds());
                i64::from(tmp.store_energy_count)
            }
            _ => i64::from(inventory_comp.info.normal_item_count(id)),
        };
        if owned < needed {
            return false;
        }
    }
    true
}

pub fn consume_costs<S: PushSink + ?Sized>(
    sink: &mut S,
    mut dirty_saves: Option<&mut crate::schedulers::DirtySaveQueue>,
    fs: &FileSystem,
    basic_comp: &mut PlayerBasicComponent,
    inventory_comp: &mut PlayerInventoryComponent,
    costs: &[CostItem],
) -> io::Result<bool> {
    if !has_costs(basic_comp, inventory_comp, costs) {
        return Ok(false);
    }

    let mut totals: HashMap<i32, i32> = HashMap::new();
    let mut ordered_ids = Vec::new();
    for entry in costs {
        if entry.id <= 0 || entry.count <= 0 {
            continue;
        }
        if let Some(prev) = totals.get_mut(&entry.id) {
            let Some(next) = prev.checked_add(entry.count) else {
                return Ok(false);
            };
            *prev = next;
        } else {
            ordered_ids.push(entry.id);
            totals.insert(entry.id, entry.count);
        }
    }
    if ordered_ids.is_empty() {
        return Ok(true);
    }

    let mut basic_dirty = false;
    let mut energy_dirty = false;
    let mut inv_dirty = false;
    let mut updated_items = Vec::new();
    let mut removed_item_ids = Vec::new();
    let mut attr_updates = Vec::new();

    for id in ordered_ids {
        let count = totals.get(&id).copied().unwrap_or(0);
        if count <= 0 {
            continue;
        }
        if id == 2 {
            basic_comp.info.attributes.coin -= count;
            basic_dirty = true;
            updated_items.push(PbNormalItem {
                Id: 2,
                Count: basic_comp.info.attributes.coin,
                ExpireTime: 0,
            });
            attr_updates.push(PlayerAttr {
                Key: Some(PlayerAttrKey::Coin),
                ValueType: Some(PlayerAttrType::Int32),
                Value: Some(PlayerAttrValueOneof::Int32Value(
                    basic_comp.info.attributes.coin,
                )),
            });
        } else if id == 3 {
            let next_val = basic_comp.info.attributes.rare_coin - count;
            basic_comp.info.attributes.rare_coin = next_val;
            basic_dirty = true;
            updated_items.push(PbNormalItem {
                Id: 3,
                Count: next_val,
                ExpireTime: 0,
            });
            attr_updates.push(PlayerAttr {
                Key: Some(PlayerAttrKey::RareCoin),
                ValueType: Some(PlayerAttrType::Int32),
                Value: Some(PlayerAttrValueOneof::Int32Value(next_val)),
            });
        } else if id == 4 {
            basic_comp.info.attributes.cash_coin -= count;
            basic_dirty = true;
            updated_items.push(PbNormalItem {
                Id: 4,
                Count: basic_comp.info.attributes.cash_coin,
                ExpireTime: 0,
            });
            attr_updates.push(PlayerAttr {
                Key: Some(PlayerAttrKey::CashCoin),
                ValueType: Some(PlayerAttrType::Int32),
                Value: Some(PlayerAttrValueOneof::Int32Value(
                    basic_comp.info.attributes.cash_coin,
                )),
            });
        } else if id == 5 {
            let now_sec = energy::now_seconds();
            energy::sync_energy(basic_comp, now_sec);
            let was_full = basic_comp.info.energy_count >= energy::WAVEPLATE_NATURAL_CAP;
            basic_comp.info.energy_count -= count;
            if was_full && basic_comp.info.energy_count < energy::WAVEPLATE_NATURAL_CAP {
                basic_comp.info.last_renew_energy_time = now_sec;
            }
            basic_dirty = true;
            energy_dirty = true;
        } else if id == 6 {
            let now_sec = energy::now_seconds();
            energy::sync_energy(basic_comp, now_sec);
            basic_comp.info.store_energy_count -= count;
            basic_dirty = true;
            energy_dirty = true;
        } else {
            let _ = inventory_comp.info.consume_normal_item(id, count);
            inv_dirty = true;
            let remaining = inventory_comp.info.normal_item_count(id);
            if remaining <= 0 {
                removed_item_ids.push(id);
            } else {
                updated_items.push(PbNormalItem {
                    Id: id,
                    Count: remaining,
                    ExpireTime: 0,
                });
            }
        }
    }

    if inv_dirty {
        if let Some(ds) = dirty_saves.as_deref_mut() {
            ds.mark_inventory_dirty();
        } else {
            let inv_path = format!(
                "player/{}/{}",
                inventory_comp.player_id,
                InventoryInfo::DATA_PATH
            );
            comp_util::save_struct(fs, &inventory_comp.info, &inv_path)?;
        }
    }
    if basic_dirty {
        if let Some(ds) = dirty_saves.as_deref_mut() {
            ds.mark_basic_dirty();
        } else {
            let basic_path = format!("player/{}/basic_info", basic_comp.player_id);
            comp_util::save_struct(fs, &basic_comp.info, &basic_path)?;
        }
    }

    if !updated_items.is_empty() {
        sink.push(
            NormalItemUpdateNotify::MSG_ID,
            &NormalItemUpdateNotify {
                NormalItemList: updated_items,
                NoTips: true,
            },
        );
    }
    if !removed_item_ids.is_empty() {
        sink.push(
            NormalItemRemoveNotify::MSG_ID,
            &NormalItemRemoveNotify {
                NormalItemIdList: removed_item_ids,
            },
        );
    }
    if !attr_updates.is_empty() {
        sink.push(
            PlayerAttrNotify::MSG_ID,
            &PlayerAttrNotify {
                Attributes: attr_updates,
            },
        );
    }
    if energy_dirty {
        energy::push_energy_notify(sink, basic_comp);
    }

    Ok(true)
}
