use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MetadataFieldKind {
    Text,
    MultiLine,
    List,
    Rating,
    Number,
    Date,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataField {
    pub key: String,
    pub label: String,
    pub kind: MetadataFieldKind,
    pub value: String,
    pub editable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataSnapshot {
    pub path: PathBuf,
    pub file_name: String,
    pub size_bytes: u64,
    pub fields: Vec<MetadataField>,
    pub has_location: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataEdit {
    pub updates: HashMap<String, String>,
    pub remove_location: bool,
    pub strip_all: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExifToolTag {
    pub group: String,
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExifToolResult {
    pub available: bool,
    pub tags: Vec<ExifToolTag>,
    pub error: Option<String>,
}
