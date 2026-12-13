//! ATLink v0 核心配置、状态目录与无密钥状态快照（核心层，严禁引用前端/serve）。

mod storage;

pub(crate) use storage::{
    AtlinkPolicy, AtlinkStatusSnapshot, DEFAULT_ATLINK_HUB_URL, clear_state_dir,
    default_machine_label, detail_level_as_str, load_identity_summary, parse_detail_level,
    state_dir_for_storage_root, validate_hub_url, validate_machine_label,
};
