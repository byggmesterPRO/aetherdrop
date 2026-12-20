use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use crate::custom_actions::CustomWheelAction;
use crate::file_set::FileSet;
use crate::operations::{OperationDescriptor, OperationMode};
use crate::registry::OperationRegistry;

/// Groups, filters, orders, and remembers radial wheel options.
pub struct OperationMenu;

impl OperationMenu {
    /// Collapses grouped operations (with ≥2 members) into synthetic `group.<id>`
    /// headers. Single-member groups stay uncollapsed on the top level.
    pub fn top_level(all: &[OperationDescriptor]) -> Vec<OperationDescriptor> {
        let mut group_counts: HashMap<&str, usize> = HashMap::new();
        for op in all {
            if let Some(ref g) = op.group {
                *group_counts.entry(g.id.as_str()).or_insert(0) += 1;
            }
        }

        let mut emitted_groups: HashSet<&str> = HashSet::new();
        let mut top = Vec::new();

        for op in all {
            if let Some(ref g) = op.group {
                if group_counts.get(g.id.as_str()).copied().unwrap_or(0) >= 2 {
                    if emitted_groups.insert(g.id.as_str()) {
                        top.push(OperationDescriptor {
                            id: format!("{}{}", OperationDescriptor::GROUP_PREFIX, g.id),
                            provider_id: op.provider_id.clone(),
                            mode: op.mode,
                            label: g.label.clone(),
                            glyph: g.glyph.clone(),
                            drop_text: op.drop_text.clone(),
                            drop_insert: op.drop_insert.clone(),
                            progress_title: op.progress_title.clone(),
                            order: op.order,
                            mirror_glyph: g.mirror_glyph,
                            group: Some(g.clone()),
                            needs_input: false,
                            done_title: None,
                        });
                    }
                    continue;
                }
            }
            top.push(op.clone());
        }

        top
    }

    /// Returns all member operations belonging to `group_id`.
    pub fn members(all: &[OperationDescriptor], group_id: &str) -> Vec<OperationDescriptor> {
        all.iter()
            .filter(|op| op.group.as_ref().map(|g| g.id.as_str()) == Some(group_id))
            .cloned()
            .collect()
    }

    /// Default operation executed when dropping directly on a group header.
    pub fn default_for(all: &[OperationDescriptor], group_id: &str) -> Option<OperationDescriptor> {
        Self::members(all, group_id).into_iter().next()
    }

    /// Returns the maximum number of slices on any page (top-level or sub-group)
    /// across the provided mode lists so the wheel maintains constant size.
    pub fn busiest(modes: &[Vec<OperationDescriptor>]) -> usize {
        let mut max_count = 0usize;
        for ops in modes {
            let top = Self::top_level(ops);
            max_count = max_count.max(top.len());
            let mut group_counts: HashMap<&str, usize> = HashMap::new();
            for op in ops {
                if let Some(ref g) = op.group {
                    *group_counts.entry(g.id.as_str()).or_insert(0) += 1;
                }
            }
            for count in group_counts.values() {
                max_count = max_count.max(*count);
            }
        }
        max_count
    }
}

/// Filters hidden options or groups configured in Settings -> Wheel.
pub struct WheelFilter;

impl WheelFilter {
    pub fn group_key(group_id: &str) -> String {
        format!("group:{group_id}")
    }

    /// Dynamic per-folder IDs containing `|` are not individually hideable.
    pub fn option_key(op: &OperationDescriptor) -> Option<String> {
        if op.id.contains('|') {
            None
        } else {
            Some(op.id.clone())
        }
    }

    pub fn is_hidden(op: &OperationDescriptor, hidden: &HashSet<String>) -> bool {
        if let Some(ref g) = op.group {
            if hidden.contains(&Self::group_key(&g.id)) {
                return true;
            }
        }
        if let Some(key) = Self::option_key(op) {
            if hidden.contains(&key) {
                return true;
            }
        }
        false
    }

    pub fn apply(ops: Vec<OperationDescriptor>, hidden: &[String]) -> Vec<OperationDescriptor> {
        if hidden.is_empty() {
            return ops;
        }
        let set: HashSet<String> = hidden.iter().cloned().collect();
        ops.into_iter()
            .filter(|op| !Self::is_hidden(op, &set))
            .collect()
    }
}

/// Custom user ordering for wheel slots from Settings -> Wheel.
pub struct WheelOrder;

impl WheelOrder {
    pub fn slot_key(op: &OperationDescriptor) -> String {
        if let Some(gid) = op.group_header_id() {
            WheelFilter::group_key(gid)
        } else if let Some(ref g) = op.group {
            WheelFilter::group_key(&g.id)
        } else {
            op.id.clone()
        }
    }

    pub fn apply(
        mut ops: Vec<OperationDescriptor>,
        order: &[String],
    ) -> Vec<OperationDescriptor> {
        if order.is_empty() {
            return ops;
        }
        let rank: HashMap<&str, usize> = order
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_str(), i))
            .collect();
        ops.sort_by_key(|op| {
            let key = Self::slot_key(op);
            let r = rank
                .get(key.as_str())
                .or_else(|| rank.get(op.id.as_str()))
                .copied()
                .unwrap_or(usize::MAX);
            (r, op.order)
        });
        ops
    }
}

/// Optional "Put last choice first" memory keyed by `(mode, sorted extensions)`.
pub struct WheelMemory;

impl WheelMemory {
    pub fn key_for(mode: OperationMode, files: &FileSet) -> String {
        let exts: Vec<String> = files.extensions().into_iter().collect();
        format!("{:?}|{}", mode, exts.join(","))
    }

    pub fn apply(
        mut ops: Vec<OperationDescriptor>,
        preferred_slot: Option<&str>,
    ) -> Vec<OperationDescriptor> {
        let Some(slot) = preferred_slot else {
            return ops;
        };
        if let Some(pos) = ops
            .iter()
            .position(|op| op.id == slot || WheelOrder::slot_key(op) == slot)
        {
            let chosen = ops.remove(pos);
            ops.insert(0, chosen);
        }
        ops
    }
}

/// One hideable/orderable wheel choice (an option, a group, or a member inside a group).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WheelChoice {
    pub key: String,
    pub label: String,
    pub glyph: Option<String>,
    pub is_custom: bool,
}

/// A top-level slice on the wheel as shown in Settings -> Wheel.
/// `members` is non-empty when the slice expands into a sub-group (2+ members).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WheelEntry {
    pub choice: WheelChoice,
    pub members: Vec<WheelChoice>,
}

/// All slices available in one wheel mode (Convert / Tools / Actions) for a file kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WheelModeSection {
    pub mode: OperationMode,
    pub entries: Vec<WheelEntry>,
}

/// Everything AetherDrop offers for one kind of file (Photos, Video, Audio, PDF, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WheelCategory {
    pub title: &'static str,
    pub glyph: &'static str,
    pub modes: Vec<WheelModeSection>,
}

/// Queries the live `OperationRegistry` against sample files to build the Settings -> Wheel
/// catalog, always staying in sync with every provider and user-defined custom action.
pub struct WheelCatalogBuilder;

impl WheelCatalogBuilder {
    const SAMPLES: &'static [(&'static str, &'static str, &'static [&'static [&'static str]])] = &[
        ("Photos", "\u{EB9F}", &[&["photo.jpg"], &["photo-1.jpg", "photo-2.png"]]),
        ("Video", "\u{E714}", &[&["clip.mp4"], &["clip-1.mp4", "clip-2.mp4"]]),
        ("Audio", "\u{E8D6}", &[&["song.mp3"]]),
        ("PDF", "\u{E8A5}", &[&["document.pdf"], &["document-1.pdf", "document-2.pdf"]]),
        (
            "Documents",
            "\u{E8A5}",
            &[
                &["report.docx"],
                &["report-1.docx", "report-2.docx"],
                &["report.doc"],
                &["sheet.xls"],
                &["slides.ppt"],
                &["drawing.cdr"],
            ],
        ),
        ("Archives", "\u{E7B8}", &[&["archive.zip"]]),
        ("Any file", "\u{E7C3}", &[&["notes.txt"]]),
    ];

    pub fn build(
        registry: &OperationRegistry,
        custom_actions: &[CustomWheelAction],
    ) -> Vec<WheelCategory> {
        let dir = std::env::temp_dir().join("AetherDrop").join("wheel-catalog");
        let _ = fs::create_dir_all(&dir);

        let real = |name: &str| -> PathBuf {
            let p = dir.join(name);
            if !p.exists() {
                let _ = fs::write(&p, []);
            }
            p
        };

        let mut categories = Vec::new();
        for &(title, glyph, sets) in Self::SAMPLES {
            let file_sets: Vec<FileSet> = sets
                .iter()
                .map(|names| FileSet::from_paths(names.iter().map(|n| real(n))))
                .collect();

            let mut modes = Vec::new();
            for mode in OperationMode::ALL {
                let mut seen_ids = HashSet::new();
                let mut flat: Vec<OperationDescriptor> = Vec::new();

                for fs_set in &file_sets {
                    for op in registry.query(fs_set, mode) {
                        if op.provider_id == CustomWheelAction::PROVIDER_ID {
                            continue;
                        }
                        if seen_ids.insert(op.id.clone()) {
                            flat.push(op);
                        }
                    }
                }

                // Overlay draft custom actions so edits preview immediately in Settings -> Wheel.
                for (idx, custom) in custom_actions.iter().enumerate() {
                    if custom.mode != mode {
                        continue;
                    }
                    if file_sets.iter().any(|fs_set| custom.matches_files(fs_set)) {
                        let desc = custom.to_descriptor(idx);
                        if seen_ids.insert(desc.id.clone()) {
                            flat.push(desc);
                        }
                    }
                }

                flat.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.label.cmp(&b.label)));

                let mut entries = Vec::new();
                let mut seen_groups = HashSet::new();
                for op in &flat {
                    if let Some(ref g) = op.group {
                        if !seen_groups.insert(g.id.clone()) {
                            continue;
                        }
                        let raw_members: Vec<WheelChoice> = flat
                            .iter()
                            .filter(|o| {
                                o.group.as_ref().map(|og| og.id.as_str()) == Some(g.id.as_str())
                            })
                            .filter_map(|o| {
                                WheelFilter::option_key(o).map(|key| WheelChoice {
                                    key,
                                    label: o.label.clone(),
                                    glyph: o.glyph.clone(),
                                    is_custom: o.provider_id == CustomWheelAction::PROVIDER_ID,
                                })
                            })
                            .collect();
                        let members = if raw_members.len() >= 2 {
                            raw_members
                        } else {
                            Vec::new()
                        };
                        entries.push(WheelEntry {
                            choice: WheelChoice {
                                key: WheelFilter::group_key(&g.id),
                                label: g.label.clone(),
                                glyph: g.glyph.clone(),
                                is_custom: false,
                            },
                            members,
                        });
                    } else if let Some(key) = WheelFilter::option_key(op) {
                        entries.push(WheelEntry {
                            choice: WheelChoice {
                                key,
                                label: op.label.clone(),
                                glyph: op.glyph.clone(),
                                is_custom: op.provider_id == CustomWheelAction::PROVIDER_ID,
                            },
                            members: Vec::new(),
                        });
                    }
                }

                if !entries.is_empty() {
                    modes.push(WheelModeSection { mode, entries });
                }
            }

            if !modes.is_empty() {
                categories.push(WheelCategory {
                    title,
                    glyph,
                    modes,
                });
            }
        }
        categories
    }

    /// Orders wheel entries using the same rule as the real wheel (`option_order` first, then default).
    pub fn ordered_entries(entries: &[WheelEntry], option_order: &[String]) -> Vec<WheelEntry> {
        if option_order.is_empty() {
            return entries.to_vec();
        }
        let mut rank: HashMap<&str, usize> = HashMap::new();
        for (i, k) in option_order.iter().enumerate() {
            rank.entry(k.as_str()).or_insert(i);
        }
        let mut indexed: Vec<(usize, WheelEntry)> = entries.iter().cloned().enumerate().collect();
        indexed.sort_by_key(|(i, e)| {
            let r = rank.get(e.choice.key.as_str()).copied().unwrap_or(usize::MAX);
            (r, *i)
        });
        indexed.into_iter().map(|(_, e)| e).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operations::OperationGroup;

    fn sample_op(id: &str, order: i32, group: Option<&str>) -> OperationDescriptor {
        OperationDescriptor {
            id: id.into(),
            provider_id: "test".into(),
            mode: OperationMode::Convert,
            label: id.into(),
            glyph: None,
            drop_text: id.into(),
            drop_insert: id.into(),
            progress_title: id.into(),
            order,
            mirror_glyph: false,
            group: group.map(|g| OperationGroup::new(g, g)),
            needs_input: false,
            done_title: None,
        }
    }

    #[test]
    fn collapses_multi_member_groups_only() {
        let ops = vec![
            sample_op("png", 1, None),
            sample_op("c1", 2, Some("compress")),
            sample_op("c2", 3, Some("compress")),
            sample_op("solo", 4, Some("single")),
        ];
        let top = OperationMenu::top_level(&ops);
        assert_eq!(top.len(), 3);
        assert_eq!(top[0].id, "png");
        assert_eq!(top[1].id, "group.compress");
        assert_eq!(top[2].id, "solo");
        assert_eq!(OperationMenu::members(&ops, "compress").len(), 2);
        assert_eq!(OperationMenu::default_for(&ops, "compress").unwrap().id, "c1");
    }

    #[test]
    fn wheel_filter_hides_options_groups_and_custom_actions() {
        let custom = CustomWheelAction {
            id: "send-vlc".into(),
            name: "VLC".into(),
            target: "vlc.exe".into(),
            mode: OperationMode::Actions,
            ..Default::default()
        };
        let ops = vec![
            sample_op("png", 1, None),
            sample_op("c1", 2, Some("compress")),
            sample_op("c2", 3, Some("compress")),
            custom.to_descriptor(0),
        ];
        let hidden = vec![
            "group:compress".to_string(),
            "custom.send-vlc".to_string(),
        ];
        let filtered = WheelFilter::apply(ops, &hidden);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "png");
    }

    #[test]
    fn wheel_catalog_overlays_custom_actions_and_orders_entries() {
        let empty_registry = OperationRegistry::new(Vec::new());
        let custom = vec![
            CustomWheelAction {
                id: "opt-img".into(),
                name: "Optimize.bat".into(),
                target: r"C:\tools\opt.bat".into(),
                mode: OperationMode::Actions,
                extensions: ".jpg, .png".into(),
                ..Default::default()
            },
            CustomWheelAction {
                id: "open-vscode".into(),
                name: "VS Code".into(),
                target: "code.exe".into(),
                mode: OperationMode::Actions,
                extensions: String::new(),
                ..Default::default()
            },
        ];
        let cats = WheelCatalogBuilder::build(&empty_registry, &custom);
        let photos = cats.iter().find(|c| c.title == "Photos").unwrap();
        let actions = photos
            .modes
            .iter()
            .find(|m| m.mode == OperationMode::Actions)
            .unwrap();
        assert_eq!(actions.entries.len(), 2);

        let ordered = WheelCatalogBuilder::ordered_entries(
            &actions.entries,
            &["custom.open-vscode".to_string()],
        );
        assert_eq!(ordered[0].choice.key, "custom.open-vscode");
        assert_eq!(ordered[1].choice.key, "custom.opt-img");

        // Any file should only get the unrestricted custom action
        let any = cats.iter().find(|c| c.title == "Any file").unwrap();
        let any_actions = any
            .modes
            .iter()
            .find(|m| m.mode == OperationMode::Actions)
            .unwrap();
        assert_eq!(any_actions.entries.len(), 1);
        assert_eq!(any_actions.entries[0].choice.key, "custom.open-vscode");
    }
}
