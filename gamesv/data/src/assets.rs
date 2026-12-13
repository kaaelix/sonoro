use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::asset_indexes::AssetIndexes;
use crate::data_tables::{DataTables, TableRef};
use crate::fsm_graph_registry::FsmGraphRegistry;
use crate::lazy_flow_store::LazyFlowStore;
use crate::lazy_node_store::LazyNodeStore;
use crate::reward_index::RewardIndex;
use crate::tables::blueprint_config::BlueprintConfig;
use crate::tables::level_entity_config::LevelEntityConfig;
use crate::tables::template_config::TemplateConfig;

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct AlertAreaConfigEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Description: String,
    #[serde(default)]
    pub CreatorId: i32,
    #[serde(default)]
    pub MinValue: f64,
    #[serde(default)]
    pub MaxValue: f64,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockGridSize {
    #[serde(default)]
    pub X: i32,
    #[serde(default)]
    pub Y: i32,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockBlockInit {
    #[serde(default)]
    pub Type: String,
    #[serde(default)]
    pub BlockId: i32,
    #[serde(default)]
    pub LayType: Option<String>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockCellItem {
    #[serde(default)]
    pub Type: String,
    #[serde(default)]
    pub Key: Option<i32>,
    #[serde(default)]
    pub InitActive: Option<bool>,
    #[serde(default)]
    pub Direction: Option<String>,
    #[serde(default)]
    pub Height: Option<f64>,
    #[serde(default)]
    pub Path: Option<RollBlockCellPath>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockCellPath {
    #[serde(default)]
    pub Height: f64,
    #[serde(default)]
    pub Nodes: Vec<RollBlockGridSize>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockCellConfig {
    #[serde(default)]
    pub Type: String,
    #[serde(default)]
    pub LinkDirection: Option<String>,
    #[serde(default)]
    pub JumpDirection: Option<String>,
    #[serde(default)]
    pub Key: Option<i32>,
    #[serde(default)]
    pub Block: Option<RollBlockBlockInit>,
    #[serde(default)]
    pub Items: Vec<RollBlockCellItem>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockGridConfig {
    #[serde(default)]
    pub BoardSize: RollBlockGridSize,
    #[serde(default)]
    pub Grids: Vec<RollBlockCellConfig>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockHintStep {
    #[serde(default)]
    pub Type: String,
    #[serde(default)]
    pub BlockId: i32,
    #[serde(default)]
    pub Direction: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockLevelConfig {
    #[serde(default)]
    pub Difficulty: i32,
    #[serde(default)]
    pub GridConfig: RollBlockGridConfig,
    #[serde(default)]
    pub DefaultControlledBlockId: i32,
    #[serde(default)]
    pub HintSteps: Vec<RollBlockHintStep>,
    #[serde(default)]
    pub HintStepThreshold: Option<i32>,
    #[serde(default)]
    pub RewardId: i32,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockConfig {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub GroupName: String,
    #[serde(default)]
    pub Levels: Vec<RollBlockLevelConfig>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockTemplateBlockEntry {
    #[serde(default)]
    pub BlockType: String,
    #[serde(default)]
    pub TemplateId: String,
    #[serde(default)]
    pub PhantomTemplateId: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockTemplateGridEntry {
    #[serde(default)]
    pub GridType: String,
    #[serde(default)]
    pub TemplateId: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockTemplateItemEntry {
    #[serde(default)]
    pub ItemType: String,
    #[serde(default)]
    pub TemplateId: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct RollBlockTemplateConfig {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Name: String,
    #[serde(default)]
    pub Length: f32,
    #[serde(default)]
    pub DelayTime: f32,
    #[serde(default)]
    pub DeadDelayTime: f32,
    #[serde(default)]
    pub BlockTemplate: Vec<RollBlockTemplateBlockEntry>,
    #[serde(default)]
    pub GridTemplates: Vec<RollBlockTemplateGridEntry>,
    #[serde(default)]
    pub ItemTemplates: Vec<RollBlockTemplateItemEntry>,
    #[serde(default)]
    pub TreasureTemplate: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct DollGrabItemComboEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Name: String,
    #[serde(default)]
    pub MainItemId: i32,
    #[serde(default)]
    pub PartItemIds: Vec<i32>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct FurnitureConfigEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub ActivityId: i32,
    #[serde(default)]
    pub TagId: i32,
    #[serde(default)]
    pub Atmosphere: i32,
    #[serde(default)]
    pub EntityId: i64,
    #[serde(default)]
    pub IsEntityGroup: bool,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct SpringFestivalDefaultFurnitures {
    #[serde(default)]
    pub ArrayInt: Vec<i32>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct SpringFestivalAreaEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Floor: i32,
    #[serde(default)]
    pub ActivityId: i32,
    #[serde(default)]
    pub MaxAtmosphere: i32,
    #[serde(default)]
    pub SlotEntityIds: Vec<i32>,
    #[serde(default)]
    pub AtmosphereLevelId: i32,
    #[serde(default)]
    pub DefaultFurnitures: HashMap<String, SpringFestivalDefaultFurnitures>,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct SpringFestivalSkipEntryCfg {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Activity: i32,
    #[serde(default)]
    pub FinishCondition: i32,
    #[serde(default)]
    pub UnlockCondition: i32,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct BattleTagConfigEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub Desc: String,
    #[serde(default)]
    pub AddTag: String,
    #[serde(default)]
    pub FinishTag: String,
}

#[allow(non_snake_case)]
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct SpringFestivalRewardEntry {
    #[serde(default)]
    pub Id: i32,
    #[serde(default)]
    pub ActivityId: i32,
    #[serde(default)]
    pub TabId: i32,
    #[serde(default)]
    pub ConditionGroup: i32,
    #[serde(default)]
    pub DropId: i32,
}

#[derive(Default)]
pub struct Assets {
    pub tables: DataTables,
    pub indexes: AssetIndexes,
    pub fsm_graphs: FsmGraphRegistry,
    pub quest_nodes: LazyNodeStore,
    pub level_play_nodes: LazyNodeStore,
    pub flow_states: LazyFlowStore,
    pub reward_index: RewardIndex,
    pub alert_area_configs: HashMap<i32, AlertAreaConfigEntry>,
    pub roll_blocks: HashMap<i32, RollBlockConfig>,
    pub roll_block_templates: HashMap<i32, RollBlockTemplateConfig>,
    pub doll_grab_combos: Vec<DollGrabItemComboEntry>,
    pub furniture_configs: HashMap<i32, FurnitureConfigEntry>,
    pub spring_festival_areas: Vec<SpringFestivalAreaEntry>,
    pub spring_festival_skip_entries: Vec<SpringFestivalSkipEntryCfg>,
    pub spring_festival_rewards: Vec<SpringFestivalRewardEntry>,
    pub battle_tags: HashMap<i32, BattleTagConfigEntry>,
    pub gameplay_cache: crate::gameplay_tables::GameplayTableCache,
}

fn read_raw_table_str(
    base_path: &str,
    tables: &DataTables,
    name: &str,
) -> String {
    if let Some(db) = tables.assets_db()
        && let Some(raw) = db.read_raw_file(name)
    {
        raw
    } else {
        let path = format!("{base_path}/{name}.json");
        std::fs::read_to_string(&path).unwrap_or_default()
    }
}

fn parse_raw_vec<T: serde::de::DeserializeOwned>(
    base_path: &str,
    tables: &DataTables,
    name: &str,
) -> Vec<T> {
    let raw = read_raw_table_str(base_path, tables, name);
    if raw.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<T>>(&raw).unwrap_or_default()
}

impl Assets {
    pub fn load(base_path: &str) -> Result<Self, String> {
        let db_candidate = Path::new(base_path)
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("assets.db");
        let db_path = if db_candidate.exists() {
            Some(db_candidate)
        } else if Path::new(crate::assets_db::DEFAULT_ASSETS_DB_PATH).exists() {
            Some(Path::new(crate::assets_db::DEFAULT_ASSETS_DB_PATH).to_path_buf())
        } else if Path::new("../../assets/assets.db").exists() {
            Some(Path::new("../../assets/assets.db").to_path_buf())
        } else {
            None
        };
        let db = if let Some(path) = db_path {
            Some(crate::assets_db::AssetsDb::open(&path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let tables = DataTables::init_with_db(base_path, db)?;
        let indexes = if let Some(db) = tables.assets_db() {
            AssetIndexes::from_db(db, &tables)?
        } else {
            AssetIndexes::from_tables(&tables)
        };
        let fsm_graphs = if let Some(db) = tables.assets_db() {
            FsmGraphRegistry::with_db(Arc::clone(db))
        } else {
            FsmGraphRegistry::from_configs(tables.ai_state_machine_config.as_slice())
        };

        let quest_path = format!("{base_path}/QuestNodeData.json");
        let lp_path = format!("{base_path}/LevelPlayNodeData.json");
        let flow_path = format!("{base_path}/FlowState.json");

        let (quest_nodes, level_play_nodes, flow_states) = if let Some(db) = tables.assets_db() {
            (
                LazyNodeStore::with_db(Arc::clone(db), 0, &quest_path),
                LazyNodeStore::with_db(Arc::clone(db), 1, &lp_path),
                LazyFlowStore::with_db(Arc::clone(db), &flow_path),
            )
        } else {
            (
                LazyNodeStore::from_file(0, &quest_path).map_err(|e| e.to_string())?,
                LazyNodeStore::from_file(1, &lp_path).map_err(|e| e.to_string())?,
                LazyFlowStore::from_file(&flow_path).map_err(|e| e.to_string())?,
            )
        };
        let reward_index = RewardIndex::new(tables.assets_db().cloned());
        let mut alert_area_configs = HashMap::new();
        for entry in parse_raw_vec::<AlertAreaConfigEntry>(base_path, &tables, "AlertAreaConfig") {
            if entry.Id > 0 {
                alert_area_configs.insert(entry.Id, entry);
            }
        }
        let mut roll_blocks = HashMap::new();
        for entry in parse_raw_vec::<RollBlockConfig>(base_path, &tables, "RollBlock") {
            if entry.Id > 0 {
                roll_blocks.insert(entry.Id, entry);
            }
        }
        let mut roll_block_templates = HashMap::new();
        for entry in parse_raw_vec::<RollBlockTemplateConfig>(base_path, &tables, "RollBlockTemplate") {
            if entry.Id > 0 {
                roll_block_templates.insert(entry.Id, entry);
            }
        }
        let doll_grab_combos =
            parse_raw_vec::<DollGrabItemComboEntry>(base_path, &tables, "DollGrabItemComboCsv");
        let mut furniture_configs = HashMap::new();
        for entry in parse_raw_vec::<FurnitureConfigEntry>(base_path, &tables, "Furniture") {
            if entry.Id > 0 {
                furniture_configs.insert(entry.Id, entry);
            }
        }
        let spring_festival_areas =
            parse_raw_vec::<SpringFestivalAreaEntry>(base_path, &tables, "SpringFestivalArea");
        let spring_festival_skip_entries = parse_raw_vec::<SpringFestivalSkipEntryCfg>(
            base_path,
            &tables,
            "SpringFestivalSkipEntry",
        );
        let spring_festival_rewards =
            parse_raw_vec::<SpringFestivalRewardEntry>(base_path, &tables, "SpringFestivalReward");
        let mut battle_tags = HashMap::new();
        for entry in parse_raw_vec::<BattleTagConfigEntry>(base_path, &tables, "BattleTag") {
            if entry.Id > 0 {
                battle_tags.insert(entry.Id, entry);
            }
        }

        Ok(Self {
            tables,
            indexes,
            fsm_graphs,
            quest_nodes,
            level_play_nodes,
            flow_states,
            reward_index,
            alert_area_configs,
            roll_blocks,
            roll_block_templates,
            doll_grab_combos,
            furniture_configs,
            spring_festival_areas,
            spring_festival_skip_entries,
            spring_festival_rewards,
            battle_tags,
            gameplay_cache: Default::default(),
        })
    }

    pub fn load_default() -> Result<Self, String> {
        let base_path = if Path::new("assets/BinData").exists()
            || Path::new(crate::assets_db::DEFAULT_ASSETS_DB_PATH).exists()
        {
            "assets/BinData"
        } else {
            "../../assets/BinData"
        };
        Self::load(base_path)
    }

    pub fn read_raw_file(&self, table_name: &str) -> Option<String> {
        if let Some(db) = self.tables.assets_db()
            && let Some(raw) = db.read_raw_file(table_name)
        {
            return Some(raw);
        }
        for dir in ["assets/BinData", "../../assets/BinData"] {
            let p = Path::new(dir).join(format!("{table_name}.json"));
            if let Ok(raw) = std::fs::read_to_string(p) {
                return Some(raw);
            }
        }
        None
    }

    pub fn read_raw_json_array(&self, table_name: &str) -> Vec<serde_json::Value> {
        self.raw_json_cached(table_name).as_ref().clone()
    }

    pub fn raw_json_cached(&self, table_name: &str) -> Arc<Vec<serde_json::Value>> {
        {
            let guard = self
                .gameplay_cache
                .raw_json_arrays
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(hit) = guard.get(table_name) {
                return Arc::clone(hit);
            }
        }
        let parsed = self
            .read_raw_file(table_name)
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        let arc = Arc::new(parsed);
        let mut guard = self
            .gameplay_cache
            .raw_json_arrays
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Arc::clone(
            guard
                .entry(table_name.to_string())
                .or_insert_with(|| Arc::clone(&arc)),
        )
    }

    pub fn parse_raw_vec_cached<T: serde::de::DeserializeOwned>(&self, table_name: &str) -> Vec<T> {
        let Some(raw) = self.read_raw_file(table_name) else {
            return Vec::new();
        };
        match serde_json::from_str::<Vec<T>>(&raw) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[gamesv-data] failed to deserialize {table_name}: {e}");
                Vec::new()
            }
        }
    }

    pub fn quest_tree_nodes(&self) -> &[crate::gameplay_tables::QuestTreeNodeEntry] {
        self.gameplay_cache
            .quest_tree_nodes
            .get_or_init(|| self.parse_raw_vec_cached("QuestTreeNode"))
    }

    pub fn quest_tree_index(&self) -> &crate::gameplay_tables::QuestTreeIndex {
        self.gameplay_cache.quest_tree_index.get_or_init(|| {
            let nodes = self.quest_tree_nodes();
            let mut main_by_quest: HashMap<i32, Vec<usize>> = HashMap::new();
            let mut by_id = HashMap::with_capacity(nodes.len());
            for (idx, tn) in nodes.iter().enumerate() {
                by_id.insert(tn.Id, idx);
                if tn.QuestType == 1 {
                    for &qid in &tn.QuestArray {
                        main_by_quest.entry(qid).or_default().push(idx);
                    }
                }
            }
            crate::gameplay_tables::QuestTreeIndex {
                main_by_quest,
                by_id,
            }
        })
    }

    pub fn short_messages(&self) -> &[crate::gameplay_tables::ShortMessageEntry] {
        self.gameplay_cache
            .short_messages
            .get_or_init(|| self.parse_raw_vec_cached("ShortMessage"))
    }

    pub fn direct_train_activities(
        &self,
    ) -> &[crate::gameplay_tables::DirectTrainActivityEntry] {
        self.gameplay_cache
            .direct_train_activities
            .get_or_init(|| self.parse_raw_vec_cached("DirectTrainActivity"))
    }

    pub fn direct_train_main(&self) -> &[crate::gameplay_tables::DirectTrainMainEntry] {
        self.gameplay_cache
            .direct_train_main
            .get_or_init(|| self.parse_raw_vec_cached("DirectTrainMain"))
    }

    pub fn level_play_mappings(
        &self,
    ) -> &[crate::gameplay_tables::LevelPlayInfoMappingEntry] {
        self.gameplay_cache
            .level_play_mappings
            .get_or_init(|| self.parse_raw_vec_cached("LevelPlayInfoMappingConfig"))
    }

    pub fn punish_reports(&self) -> &[crate::gameplay_tables::PunishReportEntry] {
        self.gameplay_cache
            .punish_reports
            .get_or_init(|| self.parse_raw_vec_cached("PunishReport"))
    }

    pub fn coop_roles(&self) -> &[crate::gameplay_tables::CoopRoleEntry] {
        self.gameplay_cache
            .coop_roles
            .get_or_init(|| self.parse_raw_vec_cached("CoopRole"))
    }

    pub fn coop_role_levels(&self) -> &[crate::gameplay_tables::CoopRoleLevelEntry] {
        self.gameplay_cache
            .coop_role_levels
            .get_or_init(|| self.parse_raw_vec_cached("CoopRoleLevel"))
    }

    pub fn coop_tasks(&self) -> &[crate::gameplay_tables::CoopTaskConfigEntry] {
        self.gameplay_cache
            .coop_tasks
            .get_or_init(|| self.parse_raw_vec_cached("CoopTaskConfig"))
    }

    pub fn coop_sp_rewards(&self) -> &[crate::gameplay_tables::CoopSpRewardEntry] {
        self.gameplay_cache
            .coop_sp_rewards
            .get_or_init(|| self.parse_raw_vec_cached("CoopSpReward"))
    }

    pub fn team_parkour_cfgs(&self) -> &[crate::gameplay_tables::TeamParkourCfgEntry] {
        self.gameplay_cache
            .team_parkour_cfgs
            .get_or_init(|| self.parse_raw_vec_cached("TeamParKOurCfg"))
    }

    pub fn team_parkour_rewards(&self) -> &[crate::gameplay_tables::TeamParkourRewardEntry] {
        self.gameplay_cache
            .team_parkour_rewards
            .get_or_init(|| self.parse_raw_vec_cached("TeamParKOurReward"))
    }

    pub fn time_schedules(&self) -> &[crate::gameplay_tables::TimeScheduleEntry] {
        self.gameplay_cache
            .time_schedules
            .get_or_init(|| self.parse_raw_vec_cached("TimeSchedule"))
    }

    pub fn mow_tower_levels(&self) -> &[crate::gameplay_tables::MultiHalfInstLevelEntry] {
        self.gameplay_cache
            .mow_tower_levels
            .get_or_init(|| self.parse_raw_vec_cached("MowTowerLevelsRe"))
    }

    pub fn slash_and_tower_cfgs(&self) -> &[crate::gameplay_tables::MultiHalfInstLevelEntry] {
        self.gameplay_cache
            .slash_and_tower_cfgs
            .get_or_init(|| self.parse_raw_vec_cached("SlashAndTowerCfg"))
    }

    pub fn boss_piling_levels(&self) -> &[crate::gameplay_tables::MultiHalfInstLevelEntry] {
        self.gameplay_cache
            .boss_piling_levels
            .get_or_init(|| self.parse_raw_vec_cached("BossPilingLevels"))
    }

    pub fn rogue_room_pools(&self) -> &[crate::gameplay_tables::RogueRoomPoolEntry] {
        self.gameplay_cache
            .rogue_room_pools
            .get_or_init(|| self.parse_raw_vec_cached("RogueRoomPool"))
    }

    pub fn rogue_room_types(&self) -> &[crate::gameplay_tables::RogueRoomTypeEntry] {
        self.gameplay_cache
            .rogue_room_types
            .get_or_init(|| self.parse_raw_vec_cached("RogueRoomType"))
    }

    pub fn rogue_season_rewards(&self) -> &[crate::gameplay_tables::RogueSeasonRewardEntry] {
        self.gameplay_cache
            .rogue_season_rewards
            .get_or_init(|| self.parse_raw_vec_cached("RogueSeasonReward"))
    }

    pub fn abyss_insts(&self) -> &[crate::gameplay_tables::AbyssInstEntry] {
        self.gameplay_cache
            .abyss_insts
            .get_or_init(|| self.parse_raw_vec_cached("AbyssInst"))
    }

    pub fn abyss_rooms(&self) -> &[crate::gameplay_tables::AbyssRoomEntry] {
        self.gameplay_cache
            .abyss_rooms
            .get_or_init(|| self.parse_raw_vec_cached("AbyssRoom"))
    }

    pub fn honami_items(&self) -> &[crate::gameplay_tables::HonamiStoryItemEntry] {
        self.gameplay_cache
            .honami_items
            .get_or_init(|| self.parse_raw_vec_cached("HonamiStoryItem"))
    }

    pub fn honami_backpacks(&self) -> &[crate::gameplay_tables::HonamiStoryBackPackEntry] {
        self.gameplay_cache
            .honami_backpacks
            .get_or_init(|| self.parse_raw_vec_cached("HonamiStoryBackPack"))
    }

    pub fn rover_rogue_rooms(&self) -> &[crate::gameplay_tables::RoverRogueRoomEntry] {
        self.gameplay_cache
            .rover_rogue_rooms
            .get_or_init(|| self.parse_raw_vec_cached("RoverRogueRoom"))
    }

    pub fn rover_rogue_goods(&self) -> &[crate::gameplay_tables::RoverRogueGoodsEntry] {
        self.gameplay_cache
            .rover_rogue_goods
            .get_or_init(|| self.parse_raw_vec_cached("RoverRogueGoods"))
    }

    pub fn rover_rogue_bless_groups(&self) -> &[crate::gameplay_tables::RoverRogueBlessGroupEntry] {
        self.gameplay_cache
            .rover_rogue_bless_groups
            .get_or_init(|| self.parse_raw_vec_cached("RoverRogueBlessGroup"))
    }

    pub fn rover_rogue_event_groups(&self) -> &[crate::gameplay_tables::RoverRogueEventGroupEntry] {
        self.gameplay_cache
            .rover_rogue_event_groups
            .get_or_init(|| self.parse_raw_vec_cached("RoverRogueEventGroup"))
    }

    pub fn rover_rogue_loots(&self) -> &[crate::gameplay_tables::RoverRogueLootEntry] {
        self.gameplay_cache
            .rover_rogue_loots
            .get_or_init(|| self.parse_raw_vec_cached("RoverRogueLoot"))
    }

    pub fn random_summons(&self) -> &[serde_json::Value] {
        self.gameplay_cache
            .random_summons
            .get_or_init(|| self.read_raw_json_array("RandomSummon"))
    }

    pub fn world_controller_entities(&self, map_id: i32) -> Arc<Vec<Arc<LevelEntityConfig>>> {
        let resolved_map_id = self.resolve_map_config_id(map_id);
        let lookup_map_id = if resolved_map_id != map_id && !self.map_has_entities_raw(map_id) {
            resolved_map_id
        } else {
            map_id
        };
        {
            let guard = self
                .gameplay_cache
                .world_controllers_by_map
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(hit) = guard.get(&lookup_map_id) {
                return Arc::clone(hit);
            }
        }

        let load_for_map = |target_map: i32| -> Vec<Arc<LevelEntityConfig>> {
            if let Some(db) = self.tables.assets_db() {
                db.query_world_controller_entities(target_map)
                    .unwrap_or_default()
            } else {
                self.tables
                    .level_entity_config
                    .as_slice()
                    .iter()
                    .filter(|cfg| cfg.MapId == target_map)
                    .filter(|cfg| {
                        let mut merged = cfg.ComponentsData.clone();
                        if let Some(tpl) = self.find_template_config(&cfg.BlueprintType) {
                            tpl.ComponentsData.merge_into(&mut merged);
                        }
                        merged.RefreshGroupComponent.is_some()
                            || merged.extra.iter().chain(merged.template_extra.iter()).any(|e| {
                                matches!(
                                    e,
                                    crate::tables::entity_components::extra::ExtraEntry::EntityBatchRefreshComponent(_)
                                        | crate::tables::entity_components::extra::ExtraEntry::DynamicSpawnMonsterComponent(_)
                                        | crate::tables::entity_components::extra::ExtraEntry::DynamicSpawnMonsterPointComponent(_)
                                        | crate::tables::entity_components::extra::ExtraEntry::TimeScheduleComponent(_)
                                )
                            })
                    })
                    .cloned()
                    .map(Arc::new)
                    .collect()
            }
        };
        let loaded = load_for_map(lookup_map_id);
        if loaded.is_empty() && resolved_map_id != lookup_map_id {
            {
                let mut guard = self
                    .gameplay_cache
                    .world_controllers_by_map
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if let Some(hit) = guard.get(&resolved_map_id).cloned() {
                    guard.insert(lookup_map_id, Arc::clone(&hit));
                    return hit;
                }
            }
            let fallback = Arc::new(load_for_map(resolved_map_id));
            let mut guard = self
                .gameplay_cache
                .world_controllers_by_map
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let cached = Arc::clone(
                guard
                    .entry(resolved_map_id)
                    .or_insert_with(|| Arc::clone(&fallback)),
            );
            guard.insert(lookup_map_id, Arc::clone(&cached));
            return cached;
        }
        let arc = Arc::new(loaded);
        let mut guard = self
            .gameplay_cache
            .world_controllers_by_map
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        Arc::clone(
            guard
                .entry(lookup_map_id)
                .or_insert_with(|| Arc::clone(&arc)),
        )
    }

    fn map_has_entities_raw(&self, map_id: i32) -> bool {
        !self.indexes.spawnable_indices_for_map(map_id).is_empty()
            || self
                .tables
                .instance_dungeon
                .as_slice()
                .iter()
                .any(|inst| inst.MapConfigId == map_id)
    }

    pub fn resolve_map_config_id(&self, instance_id: i32) -> i32 {
        self.tables
            .instance_dungeon
            .get_data_by_id(&instance_id)
            .map(|inst| inst.MapConfigId)
            .unwrap_or(instance_id)
    }

    pub fn resolve_instance_id_for_map(&self, map_config_id: i32) -> i32 {
        if let Some(inst) = self.tables.instance_dungeon.get_data_by_id(&map_config_id)
            && inst.MapConfigId == map_config_id
        {
            return inst.Id;
        }
        self.tables
            .instance_dungeon
            .as_slice()
            .iter()
            .find(|inst| inst.MapConfigId == map_config_id && inst.InstType == 1)
            .map_or(map_config_id, |inst| inst.Id)
    }

    pub fn find_level_entity(
        &self,
        map_id: i32,
        entity_id: i64,
    ) -> Option<TableRef<'_, LevelEntityConfig>> {
        if let Some(cfg) = self.indexes.find_level_entity(&self.tables, map_id, entity_id) {
            return Some(cfg);
        }
        let resolved_map_id = self.resolve_map_config_id(map_id);
        if resolved_map_id != map_id {
            return self
                .indexes
                .find_level_entity(&self.tables, resolved_map_id, entity_id);
        }
        None
    }

    pub fn find_level_entity_any_map(&self, entity_id: i64) -> Option<TableRef<'_, LevelEntityConfig>> {
        let &idx = self.indexes.level_entity_indices_by_id(entity_id).first()?;
        self.get_level_entity_by_idx(idx)
    }

    pub fn is_cross_map_level_entity(&self, map_id: i32, entity_id: i64) -> bool {
        entity_id > 0
            && self.find_level_entity(map_id, entity_id).is_none()
            && self.find_level_entity_any_map(entity_id).is_some()
    }

    pub fn is_exit_reset_to_default_target(&self, map_id: i32, entity_id: i64) -> bool {
        if entity_id <= 0 {
            return false;
        }
        if self
            .indexes
            .is_exit_reset_to_default_target(map_id, entity_id)
        {
            return true;
        }
        let resolved = self.resolve_map_config_id(map_id);
        resolved != map_id
            && self
                .indexes
                .is_exit_reset_to_default_target(resolved, entity_id)
    }

    pub fn get_level_entity_by_idx(&self, idx: u32) -> Option<TableRef<'_, LevelEntityConfig>> {
        if let Some(db) = self.tables.assets_db() {
            return db.get_level_entity_by_idx(idx).map(TableRef::Owned);
        }
        self.tables
            .level_entity_config
            .as_slice()
            .get(idx as usize)
            .map(TableRef::Borrowed)
    }

    pub fn is_entity_in_sleep(&self, map_id: i32, entity_id: i64) -> Option<bool> {
        let resolved = self.resolve_map_config_id(map_id);
        self.indexes
            .is_entity_in_sleep(map_id, entity_id)
            .or_else(|| {
                (resolved != map_id)
                    .then(|| self.indexes.is_entity_in_sleep(resolved, entity_id))
                    .flatten()
            })
            .or_else(|| self.find_level_entity(map_id, entity_id).map(|c| c.InSleep))
    }

    pub fn is_entity_pc_only(&self, map_id: i32, entity_id: i64) -> bool {
        let resolved = self.resolve_map_config_id(map_id);
        self.indexes.is_entity_pc_only(map_id, entity_id)
            || (resolved != map_id && self.indexes.is_entity_pc_only(resolved, entity_id))
    }

    pub fn find_blueprint_config(&self, blueprint_type: &str) -> Option<&BlueprintConfig> {
        self.indexes.find_blueprint_config(&self.tables, blueprint_type)
    }

    pub fn find_template_config(&self, blueprint_type: &str) -> Option<TableRef<'_, TemplateConfig>> {
        self.indexes.find_template_config(&self.tables, blueprint_type)
    }

    pub fn find_template_config_by_id(&self, id: i32) -> Option<TableRef<'_, TemplateConfig>> {
        if let Some(db) = self.tables.assets_db() {
            return db.get_template_by_id(id).map(TableRef::Owned);
        }
        self.tables.template_config.get_data_by_id(&id)
    }

    /// Resolves `RangeComponent.Shape` for a level entity with partial template fields merged.
    pub fn merged_entity_range_shape(
        &self,
        cfg: &LevelEntityConfig,
    ) -> Option<crate::tables::entity_components::range::ShapeConfig> {
        let mut range_comp = cfg.ComponentsData.RangeComponent.clone();
        if let Some(tpl) = self.find_template_config(&cfg.BlueprintType)
            && let Some(tpl_rc) = tpl.ComponentsData.RangeComponent.as_ref()
        {
            match range_comp.as_mut() {
                Some(rc) => {
                    use crate::tables::entity_components::components::MergeFields;
                    rc.merge_fields_from(tpl_rc);
                }
                None => range_comp = Some(tpl_rc.clone()),
            }
        }
        range_comp.and_then(|rc| rc.Shape)
    }

    pub fn spawn_monster_configs(
        &self,
        map_id: i32,
        entity_id: i64,
    ) -> Vec<crate::tables::entity_components::extra::SpawnMonsterConfig> {
        let cfg = self
            .find_level_entity(map_id, entity_id)
            .or_else(|| self.find_level_entity_any_map(entity_id));
        let Some(cfg) = cfg else {
            return Vec::new();
        };
        let mut merged = cfg.ComponentsData.clone();
        if let Some(tpl) = self.find_template_config(&cfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut merged);
        }
        for entry in merged.extra.iter().chain(merged.template_extra.iter()) {
            if let crate::tables::entity_components::extra::ExtraEntry::SpawnMonsterComponent(sm) =
                entry
                && !sm.SpawnMonsterConfigs.is_empty()
            {
                return sm.SpawnMonsterConfigs.clone();
            }
        }
        Vec::new()
    }

    pub fn spawn_monster_targets(&self, map_id: i32, entity_id: i64) -> Vec<i32> {
        let mut out = Vec::new();
        for wave in self.spawn_monster_configs(map_id, entity_id) {
            for tid in wave.TargetsToAwake {
                if tid > 0 && !out.contains(&tid) {
                    out.push(tid);
                }
            }
        }
        out
    }

    pub fn has_spawn_monster_component(&self, map_id: i32, entity_id: i64) -> bool {
        let cfg = self
            .find_level_entity(map_id, entity_id)
            .or_else(|| self.find_level_entity_any_map(entity_id));
        let Some(cfg) = cfg else {
            return false;
        };
        let mut merged = cfg.ComponentsData.clone();
        if let Some(tpl) = self.find_template_config(&cfg.BlueprintType) {
            tpl.ComponentsData.merge_into(&mut merged);
        }
        merged.extra.iter().chain(merged.template_extra.iter()).any(|e| {
            matches!(
                e,
                crate::tables::entity_components::extra::ExtraEntry::SpawnMonsterComponent(_)
            )
        })
    }

    pub fn quest_requires_resource(&self, quest_id: i32) -> bool {
        if self.tables.quest_resource_white.get_data_by_id(&quest_id).is_some() {
            return false;
        }
        if self
            .tables
            .quest_ref_map_block_config
            .get_data_by_id(&quest_id)
            .is_some()
        {
            return true;
        }
        self.tables
            .quest_ref_video_config
            .as_slice()
            .iter()
            .any(|v| v.QuestId == quest_id)
    }

    pub fn get_motorcycle_config_id(&self) -> Option<i32> {
        self.tables.get_motorcycle_config_id()
    }

    pub fn alert_area_bounds(&self, area_id: i32) -> (f64, f64) {
        self.alert_area_configs
            .get(&area_id)
            .map(|c| {
                let lo = c.MinValue.min(c.MaxValue);
                let hi = c.MaxValue.max(lo);
                (lo, hi)
            })
            .unwrap_or((0.0, 100.0))
    }

    pub fn battle_tag(&self, id: i32) -> Option<&BattleTagConfigEntry> {
        self.battle_tags.get(&id)
    }

    /// Resolves fallback gravity direction from `EntityGravityConfig.json`.
    pub fn find_entity_gravity(&self, map_id: i32, entity_id: i64) -> Option<[f32; 3]> {
        let raw = if map_id > 0 {
            self.tables
                .entity_gravity_config
                .get_data_by_id(&(map_id, entity_id))
                .map(|e| e.GravityDirection)
        } else {
            self.tables
                .entity_gravity_config
                .as_slice()
                .iter()
                .find(|e| e.EntityId == entity_id)
                .map(|e| e.GravityDirection)
        }?;
        let len_sq = raw[0] * raw[0] + raw[1] * raw[1] + raw[2] * raw[2];
        (len_sq > 1e-6).then_some(raw)
    }

    pub fn find_entity_owners(
        &self,
        map_id: i32,
        entity_id: i64,
    ) -> Vec<crate::assets_db::EntityOwnerRef> {
        self.tables
            .assets_db()
            .map(|db| db.query_entity_owners(map_id, entity_id))
            .unwrap_or_default()
    }

    pub fn entity_owner_quest_ids(&self, map_id: i32, entity_id: i64) -> Vec<i32> {
        self.find_entity_owners(map_id, entity_id)
            .into_iter()
            .filter_map(|r| match r {
                crate::assets_db::EntityOwnerRef::Quest(qid) => Some(qid),
                _ => None,
            })
            .collect()
    }

    pub fn entity_owner_level_play_ids(&self, map_id: i32, entity_id: i64) -> Vec<i32> {
        self.find_entity_owners(map_id, entity_id)
            .into_iter()
            .filter_map(|r| match r {
                crate::assets_db::EntityOwnerRef::LevelPlay(lpid) => Some(lpid),
                _ => None,
            })
            .collect()
    }

    pub fn find_child_entity_parents(&self, map_id: i32, entity_id: i64) -> Vec<(i32, i64)> {
        self.tables
            .assets_db()
            .map(|db| db.query_child_entity_parents(map_id, entity_id))
            .unwrap_or_default()
    }

    pub fn world_level_config(&self, world_level: i32) -> Option<&crate::inline_tables::WorldLevel> {
        self.tables
            .world_level
            .get_data_by_id(&world_level)
            .and_then(|r| match r {
                crate::data_tables::TableRef::Borrowed(v) => Some(v),
                crate::data_tables::TableRef::Owned(_) => None,
            })
    }

    pub fn instance_enter_control(
        &self,
        inst_id: i32,
    ) -> Option<&crate::inline_tables::InstanceEnterControl> {
        let dg = self.tables.instance_dungeon.get_data_by_id(&inst_id)?;
        let ctrl_id = dg.EnterControlId;
        (ctrl_id > 0)
            .then(|| match self.tables.instance_enter_control.get_data_by_id(&ctrl_id) {
                Some(crate::data_tables::TableRef::Borrowed(v)) => Some(v),
                _ => None,
            })
            .flatten()
    }

    pub fn instance_gameplay_mode(
        &self,
        inst_id: i32,
    ) -> Option<&crate::inline_tables::InstanceGameplayMode> {
        let dg = self.tables.instance_dungeon.get_data_by_id(&inst_id)?;
        let mode_id = dg.GameplayMode;
        (mode_id > 0)
            .then(|| match self.tables.instance_gameplay_mode.get_data_by_id(&mode_id) {
                Some(crate::data_tables::TableRef::Borrowed(v)) => Some(v),
                _ => None,
            })
            .flatten()
    }

    pub fn instance_disables_all_player_roles(&self, inst_id: i32) -> bool {
        self.instance_gameplay_mode(inst_id)
            .is_some_and(|m| m.DisableAllPlayerRole)
    }

    pub fn instance_random_plot(
        &self,
        id: i32,
    ) -> Option<&crate::inline_tables::InstanceRandomPlot> {
        match self.tables.instance_random_plot.get_data_by_id(&id) {
            Some(crate::data_tables::TableRef::Borrowed(v)) => Some(v),
            _ => None,
        }
    }

    pub fn instance_random_plot_for_inst(
        &self,
        inst_id: i32,
    ) -> Option<&crate::inline_tables::InstanceRandomPlot> {
        self.tables
            .instance_random_plot
            .as_slice()
            .iter()
            .find(|r| r.InstId == inst_id)
    }

    pub fn common_bt_data(&self, id: i32) -> Option<&crate::inline_tables::CommonBtData> {
        match self.tables.common_bt_data.get_data_by_id(&id) {
            Some(crate::data_tables::TableRef::Borrowed(v)) => Some(v),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Assets;

    #[test]
    fn load_resolves_assets_db_when_bindata_dir_missing() {
        let db_path = crate::assets_db::test_assets_db_path();
        if !db_path.is_file() {
            return;
        }
        let non_existent = db_path
            .parent()
            .expect("assets dir")
            .join("NonExistentBinData");
        let assets = Assets::load(&non_existent.to_string_lossy())
            .expect("Assets::load must open sibling assets.db without BinData dir");
        assert!(assets.tables.assets_db().is_some());
        assert!(!assets.tables.role_info.items.is_empty());
        for tbl in [
            "FishingTechEffect",
            "FishingPoint",
            "FishingCage",
            "MotorLvl",
            "MaterialReplace",
            "AutoPilotCircles",
        ] {
            assert!(
                !assets.read_raw_json_array(tbl).is_empty(),
                "assets.db raw_files must contain {tbl}"
            );
        }
    }

    #[test]
    fn core_world_and_quest_tables_and_lazy_entity_owners() {
        let db_path = crate::assets_db::test_assets_db_path();
        if !db_path.is_file() {
            return;
        }
        let bindata_dir = db_path.parent().expect("assets dir").join("BinData");
        let assets = Assets::load(&bindata_dir.to_string_lossy()).expect("load assets");
        assert_eq!(assets.tables.entity_gravity_config.items.len(), 528);
        assert_eq!(assets.tables.weather_switch.items.len(), 7);
        assert_eq!(assets.tables.world_level.items.len(), 8);
        assert_eq!(assets.tables.quest_branch_config.items.len(), 2);
        assert_eq!(assets.tables.quest_branch_page_config.items.len(), 1);
        assert_eq!(assets.tables.quest_branch_component_group.items.len(), 36);
        assert_eq!(assets.tables.quest_time_point.items.len(), 19);
        assert_eq!(assets.tables.quest_tracking_config.items.len(), 10);
        assert_eq!(assets.tables.role_quest.items.len(), 6);
        assert_eq!(assets.tables.instance_enter_control.items.len(), 2);
        assert_eq!(assets.tables.instance_gameplay_mode.items.len(), 7);
        assert_eq!(assets.tables.instance_random_plot.items.len(), 1);
        assert_eq!(assets.tables.common_bt_data.items.len(), 4);

        let r210 = assets.tables.recall_config.get_data_by_id(&210_000).unwrap();
        assert_eq!(r210.RecallQuests.get("121700000").copied(), Some(114_000_026));
        let r21040 = assets.tables.recall_config.get_data_by_id(&210_040).unwrap();
        assert_eq!(r21040.RecallLevels.get("251700010").copied(), Some(109_000_062));

        assert_eq!(assets.entity_owner_quest_ids(8, 2), vec![880_000_011]);
        assert_eq!(assets.entity_owner_level_play_ids(8, 11_000_213), vec![11_000_011]);
        assert_eq!(assets.find_child_entity_parents(8, 16_000_422), vec![(8, 109_700_016)]);

        let e368 = assets.find_level_entity(903, 109_750_368).expect("109750368");
        let s368 = assets.merged_entity_range_shape(&e368).expect("shape 109750368");
        assert_eq!(s368.Type.as_deref(), Some("Box"));
        let sz368 = s368.Size.expect("size 109750368");
        assert_eq!((sz368.X, sz368.Y, sz368.Z), (Some(400.0), Some(400.0), Some(100.0)));

        let e536 = assets.find_level_entity(903, 109_750_536).expect("109750536");
        let s536 = assets.merged_entity_range_shape(&e536).expect("shape 109750536");
        let sz536 = s536.Size.expect("size 109750536");
        assert_eq!((sz536.X, sz536.Y, sz536.Z), (Some(600.0), Some(1000.0), Some(200.0)));

        let e373 = assets.find_level_entity(903, 109_750_373).expect("109750373");
        let s373 = assets.merged_entity_range_shape(&e373).expect("shape 109750373");
        assert_eq!(s373.Type.as_deref(), Some("Sphere"));
        assert_eq!(s373.Radius, Some(1000.0));
        assert!(s373.Size.is_none());
    }
}
