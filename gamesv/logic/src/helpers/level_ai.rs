use std::io;

use serde_json::Value;
use sonoro_gamesv_data::tables::entity_components::extra::{ExtraEntry, ExtraKind};

use crate::helpers::condition;
use crate::helpers::entity_motion;
use crate::helpers::quest_actions;
use crate::helpers::quest_engine;
use crate::helpers::quest_types::{QuestContext, json_int, json_str};
use crate::schedulers::MotionSource;
use crate::scene::now_millis;
use crate::sink::PushSink;

fn has_level_ai_states(ctx: &QuestContext<'_, impl PushSink + ?Sized>, cfg_id: i32) -> bool {
    let Some(instance_id) = ctx.scene.as_deref().map(|s| s.instance_id) else {
        return false;
    };
    let Some(lcfg) = ctx.assets.find_level_entity(instance_id, i64::from(cfg_id)) else {
        return false;
    };
    if let Some(ExtraEntry::LevelAiComponent(lai)) =
        lcfg.ComponentsData.find_extra_entry(ExtraKind::LevelAiComponent)
    {
        if lai.Disabled == Some(true) {
            return false;
        }
        if !lai.States.is_empty() {
            return true;
        }
    }
    ctx.assets
        .find_template_config(&lcfg.BlueprintType)
        .and_then(|tpl| {
            tpl.ComponentsData
                .find_extra_entry(ExtraKind::LevelAiComponent)
                .and_then(|entry| match entry {
                    ExtraEntry::LevelAiComponent(tlai)
                        if !tlai.Disabled.unwrap_or(false) && !tlai.States.is_empty() =>
                    {
                        Some(true)
                    }
                    _ => None,
                })
        })
        .unwrap_or(false)
}

fn resolve_level_ai_states(
    ctx: &QuestContext<'_, impl PushSink + ?Sized>,
    cfg_id: i32,
) -> Option<Vec<Value>> {
    let instance_id = ctx.scene.as_deref()?.instance_id;
    let lcfg = ctx.assets.find_level_entity(instance_id, i64::from(cfg_id))?;
    if let Some(ExtraEntry::LevelAiComponent(lai)) =
        lcfg.ComponentsData.find_extra_entry(ExtraKind::LevelAiComponent)
    {
        if lai.Disabled == Some(true) {
            return None;
        }
        if !lai.States.is_empty() {
            return Some(lai.States.clone());
        }
    }
    if let Some(tpl) = ctx.assets.find_template_config(&lcfg.BlueprintType)
        && let Some(ExtraEntry::LevelAiComponent(tlai)) =
            tpl.ComponentsData.find_extra_entry(ExtraKind::LevelAiComponent)
        && !tlai.Disabled.unwrap_or(false)
        && !tlai.States.is_empty()
    {
        return Some(tlai.States.clone());
    }
    None
}

/// Evaluates `LevelAiComponent.States` for a spawned entity and transitions it along matching
/// `Actions` / `Spline` behaviours (bounded to prevent self-looping).
pub fn evaluate_entity_level_ai<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
    cfg_id: i32,
) -> io::Result<()> {
    if cfg_id <= 0 {
        return Ok(());
    }
    let Some(states) = resolve_level_ai_states(ctx, cfg_id) else {
        return Ok(());
    };
    let Some(net_id) = ctx
        .scene
        .as_deref()
        .and_then(|s| s.find_entity_net_id_by_config_id(cfg_id))
    else {
        return Ok(());
    };

    for _hop in 0..4 {
        let mut matched_state: Option<(i32, &Value)> = None;
        {
            let mut eval_ctx = ctx.make_eval_context();
            eval_ctx.self_entity_config_id = cfg_id;
            for (idx, st) in states.iter().enumerate() {
                let state_id = json_int(st.get("StateId")).unwrap_or(idx as i32 + 1);
                let ok = match st.get("Condition") {
                    Some(cond_val) => condition::eval_inline_condition_block(&eval_ctx, cond_val),
                    None => true,
                };
                if ok {
                    matched_state = Some((state_id, st));
                    break;
                }
            }
        }
        let Some((state_id, st)) = matched_state else {
            break;
        };
        let prev = ctx
            .scene
            .as_deref()
            .and_then(|s| s.level_ai_active_states.get(&cfg_id).copied());
        if prev == Some(state_id) {
            break;
        }
        if let Some(sc) = ctx.scene.as_deref_mut() {
            sc.level_ai_active_states.insert(cfg_id, state_id);
        }

        let Some(beh) = st.get("Behaviour").and_then(Value::as_object) else {
            break;
        };
        match json_str(beh.get("Type")) {
            Some("Actions") => {
                if let Some(acts) = beh.get("Actions").and_then(Value::as_array)
                    && !acts.is_empty()
                {
                    let mut cbs = quest_engine::action_callbacks();
                    cbs.self_entity_config_id = cfg_id;
                    quest_actions::execute_action_list(ctx, &mut cbs, 0, 0, acts)?;
                    // Re-evaluate immediately in case Actions mutated a Self var triggering State N+1.
                    continue;
                }
                break;
            }
            Some("Spline") => {
                if let Some(spline_id) = json_int(beh.get("SplineEntityId"))
                    && spline_id > 0
                {
                    let now_ms = now_millis();
                    let assets = ctx.assets;
                    if let Some(sc) = ctx.scene.as_deref_mut() {
                        let _ = entity_motion::start_entity_spline_motion(
                            sc,
                            assets,
                            net_id,
                            cfg_id,
                            spline_id,
                            now_ms,
                            MotionSource::LevelAi { state_id },
                            false,
                        );
                    }
                }
                break;
            }
            _ => break,
        }
    }
    Ok(())
}

/// Evaluates `LevelAiComponent.States` across all currently spawned visible entities.
pub fn evaluate_spawned_level_ai_entities<S: PushSink + ?Sized>(
    ctx: &mut QuestContext<'_, S>,
) -> io::Result<()> {
    let cfg_ids: Vec<i32> = match ctx.scene.as_deref() {
        Some(sc) => sc
            .entities
            .iter()
            .filter_map(|e| {
                let cid = e.config.config_id;
                (cid > 0 && has_level_ai_states(ctx, cid)).then_some(cid)
            })
            .collect(),
        None => return Ok(()),
    };
    for cfg_id in cfg_ids {
        evaluate_entity_level_ai(ctx, cfg_id)?;
    }
    Ok(())
}
