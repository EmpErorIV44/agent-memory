//! Author-owned Markdown metadata. These fields describe knowledge, never access rights.
use anyhow::{ensure, Context, Result};
use serde::{de::Visitor, Deserialize, Deserializer, Serialize};
use std::{collections::HashSet, fmt};

const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentMetadata {
    #[serde(
        default,
        rename = "id",
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub stable_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub created: Option<String>,
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated: Option<String>,
    #[serde(
        default,
        deserialize_with = "strings",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tags: Vec<String>,
    #[serde(
        default,
        deserialize_with = "optional_memory",
        skip_serializing_if = "Option::is_none"
    )]
    pub memory: Option<Memory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetadataWarning {
    pub field: String,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct ReadMetadata {
    pub metadata: DocumentMetadata,
    pub warnings: Vec<MetadataWarning>,
    pub baseline_metadata_incomplete: bool,
    pub baseline_metadata_project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    #[serde(deserialize_with = "string")]
    pub id: String,
    #[serde(deserialize_with = "string")]
    pub project: String,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    #[serde(deserialize_with = "string")]
    pub summary: String,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
    #[serde(default)]
    pub relations: Vec<Relation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Decision,
    Implementation,
    Constraint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Planned,
    Implemented,
    Accepted,
    Superseded,
    Deprecated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    pub kind: EvidenceKind,
    #[serde(deserialize_with = "string")]
    pub reference: String,
    #[serde(
        default,
        deserialize_with = "optional_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Document,
    Commit,
    File,
    Test,
    Url,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Relation {
    pub kind: RelationKind,
    #[serde(deserialize_with = "string")]
    pub target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Supersedes,
    RelatesTo,
    DependsOn,
    Implements,
    Contradicts,
}

/// Validate IDs independently of any transport or storage implementation.
pub fn validate_document_id(value: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && value.trim() == value
            && value.len() <= 256
            && !value.chars().any(char::is_control),
        "ID must be a nonempty unpadded string of at most 256 bytes without control characters"
    );
    Ok(())
}

impl Memory {
    pub fn validate(&self) -> Result<()> {
        validate_document_id(&self.id).context("invalid memory.id")?;
        validate_document_id(&self.project).context("invalid memory.project")?;
        ensure!(
            !self.summary.trim().is_empty(),
            "memory.summary must be nonempty"
        );
        for evidence in &self.evidence {
            ensure!(
                !evidence.reference.trim().is_empty()
                    && !evidence.reference.chars().any(char::is_control),
                "evidence.reference must be nonempty and contain no control characters"
            );
            if let Some(description) = &evidence.description {
                ensure!(
                    !description.trim().is_empty(),
                    "evidence.description must be nonempty when present"
                );
            }
        }
        let mut relations = HashSet::new();
        for relation in &self.relations {
            validate_document_id(&relation.target).context("invalid relation.target")?;
            ensure!(relation.target != self.id, "memory cannot relate to itself");
            ensure!(
                relations.insert((relation.kind, &relation.target)),
                "duplicate memory relation"
            );
        }
        Ok(())
    }
}

fn string<'de, D: Deserializer<'de>>(deserializer: D) -> std::result::Result<String, D::Error> {
    struct StringVisitor;
    impl<'de> Visitor<'de> for StringVisitor {
        type Value = String;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a string")
        }

        fn visit_str<E: serde::de::Error>(self, value: &str) -> std::result::Result<String, E> {
            Ok(value.to_owned())
        }

        fn visit_string<E: serde::de::Error>(
            self,
            value: String,
        ) -> std::result::Result<String, E> {
            Ok(value)
        }
    }
    deserializer.deserialize_any(StringVisitor)
}

fn optional_string<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<String>, D::Error> {
    string(deserializer).map(Some)
}

fn strings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<String>, D::Error> {
    struct StrictString(String);
    impl<'de> Deserialize<'de> for StrictString {
        fn deserialize<D: Deserializer<'de>>(
            deserializer: D,
        ) -> std::result::Result<Self, D::Error> {
            string(deserializer).map(Self)
        }
    }
    Vec::<StrictString>::deserialize(deserializer)
        .map(|items| items.into_iter().map(|item| item.0).collect())
}

/// Validate an authored ISO calendar date without inferring filesystem timestamps.
pub fn validate_note_date(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    ensure!(
        bytes.len() == 10
            && bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes
                .iter()
                .enumerate()
                .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit()),
        "date must use YYYY-MM-DD"
    );
    let year: u32 = value[..4].parse()?;
    let month: u32 = value[5..7].parse()?;
    let day: u32 = value[8..].parse()?;
    let leap = year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    ensure!(
        year > 0 && day > 0 && day <= days,
        "date must be a valid Gregorian calendar day"
    );
    Ok(())
}

/// Current UTC calendar day for explicit application-managed metadata stamping.
pub fn current_date_utc() -> Result<String> {
    let date = chrono::Utc::now().format("%Y-%m-%d").to_string();
    validate_note_date(&date)?;
    Ok(date)
}

/// Validate a note date or an Obsidian local date and time, and return its calendar day.
fn authored_calendar_day(value: &str) -> Result<&str> {
    let (day, time) = value
        .split_once('T')
        .map_or((value, None), |(day, time)| (day, Some(time)));
    validate_note_date(day)?;
    if let Some(time) = time {
        let format = match time.len() {
            5 => "%H:%M",
            8 => "%H:%M:%S",
            _ => anyhow::bail!("time must use HH:MM or HH:MM:SS"),
        };
        let parsed = chrono::NaiveTime::parse_from_str(time, format)?;
        ensure!(
            parsed.format(format).to_string() == time,
            "time must use HH:MM or HH:MM:SS"
        );
    }
    Ok(day)
}

fn optional_memory<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Memory>, D::Error> {
    Memory::deserialize(deserializer).map(Some)
}

/// Return the YAML body and original-byte offset of the Markdown body.
pub(crate) fn frontmatter(text: &str) -> Result<Option<(&str, usize)>> {
    let preamble = if text.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut lines = text[preamble..].split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Ok(None);
    };
    if first.trim_end_matches(['\r', '\n']) != "---" {
        return Ok(None);
    }
    let start = preamble + first.len();
    let mut offset = start;
    for line in lines {
        let end = offset;
        offset += line.len();
        ensure!(
            offset <= MAX_FRONTMATTER_BYTES,
            "YAML frontmatter exceeds 64 KiB"
        );
        if matches!(line.trim_end_matches(['\r', '\n']), "---" | "...") {
            return Ok(Some((&text[start..end], offset)));
        }
    }
    anyhow::bail!("YAML frontmatter is missing its closing delimiter")
}

/// Read document ID and optional logical Memory from YAML; unknown ADR fields are allowed.
pub fn parse_metadata(text: &str) -> Result<DocumentMetadata> {
    let Some((yaml, _)) = frontmatter(text)? else {
        return Ok(DocumentMetadata::default());
    };
    let metadata: DocumentMetadata = if yaml.trim().is_empty() {
        DocumentMetadata::default()
    } else {
        serde_yaml_ng::from_str(yaml).context("invalid YAML frontmatter")?
    };
    if let Some(id) = &metadata.stable_id {
        validate_document_id(id).context("invalid document.id")?;
    }
    if let Some(title) = &metadata.title {
        validate_title(title)?;
    }
    if let Some(memory) = &metadata.memory {
        memory.validate()?;
    }
    let created_day = metadata
        .created
        .as_deref()
        .map(authored_calendar_day)
        .transpose()
        .context("invalid document.created")?;
    let updated_day = metadata
        .updated
        .as_deref()
        .map(authored_calendar_day)
        .transpose()
        .context("invalid document.updated")?;
    validate_date_order(created_day, updated_day)?;
    validate_tags(&metadata.tags)?;
    Ok(metadata)
}

fn validate_title(title: &str) -> Result<()> {
    ensure!(
        !title.trim().is_empty(),
        "document.title must be nonempty when present"
    );
    Ok(())
}

fn validate_date_order(created: Option<&str>, updated: Option<&str>) -> Result<()> {
    if let (Some(created), Some(updated)) = (created, updated) {
        ensure!(
            created <= updated,
            "document.created must not be later than document.updated"
        );
    }
    Ok(())
}

fn validate_tags(values: &[String]) -> Result<()> {
    ensure!(
        values.len() <= 64,
        "document.tags must contain at most 64 tags"
    );
    let mut tags = HashSet::new();
    for tag in values {
        ensure!(!tag.is_empty() && tag.trim() == tag && tag.len() <= 128 && !tag.chars().any(char::is_control), "tags must be nonempty unpadded strings of at most 128 bytes without control characters");
        ensure!(tags.insert(tag), "duplicate document tag");
    }
    ensure!(
        !(values
            .iter()
            .any(|tag| tag == "recall/always" || tag == "recall:always")
            && values
                .iter()
                .any(|tag| tag == "recall/task" || tag == "recall:task")),
        "recall/always and recall/task cannot be combined"
    );
    if values
        .iter()
        .any(|tag| tag == "recall/task" || tag == "recall:task")
    {
        ensure!(
            values
                .iter()
                .filter_map(|tag| tag
                    .strip_prefix("topic/")
                    .or_else(|| tag.strip_prefix("topic:")))
                .all(|topic| topic.chars().any(char::is_alphanumeric)),
            "topic tags must contain at least one word"
        );
    }
    Ok(())
}

/// Read authored metadata without making a malformed note unavailable to search.
/// This projection is for reads and indexing. Write validation uses `parse_metadata`.
pub fn parse_metadata_for_read(text: &str) -> ReadMetadata {
    use serde_yaml_ng::{Mapping, Value};

    if let Ok(metadata) = parse_metadata(text) {
        return ReadMetadata {
            metadata,
            ..ReadMetadata::default()
        };
    }
    let mut read = ReadMetadata::default();
    let fields = match frontmatter(text).and_then(|frontmatter| {
        let (yaml, _) = frontmatter.context("missing YAML frontmatter")?;
        serde_yaml_ng::from_str::<Mapping>(yaml).map_err(|error| {
            if let Some(location) = error.location() {
                anyhow::anyhow!(
                    "invalid YAML mapping at frontmatter line {}, column {}",
                    location.line(),
                    location.column()
                )
            } else {
                anyhow::anyhow!("frontmatter must contain a valid YAML mapping")
            }
        })
    }) {
        Ok(fields) => fields,
        Err(error) => {
            read.warn("frontmatter", error);
            return read;
        }
    };

    fn field<T>(
        fields: &Mapping,
        name: &str,
        read: &mut ReadMetadata,
        parse: impl FnOnce(DocumentMetadata) -> Result<T>,
    ) -> Option<T> {
        let key = Value::String(name.to_owned());
        let value = fields.get(&key)?;
        // Reuse the strict field deserializers, including rejection of YAML
        // types that serde may otherwise coerce to strings.
        let only_field = Mapping::from_iter([(key, value.clone())]);
        let result = serde_yaml_ng::from_value(Value::Mapping(only_field))
            .map_err(|_| {
                let reason = match name {
                    "tags" => "expected a list of strings",
                    "memory" => "expected a Memory mapping with valid fields and values",
                    _ => "expected a string",
                };
                anyhow::anyhow!("{reason}")
            })
            .and_then(parse);
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                read.warn(name, error);
                None
            }
        }
    }

    read.metadata.stable_id = field(&fields, "id", &mut read, |metadata| {
        let id = metadata.stable_id.context("id must be a string")?;
        validate_document_id(&id)?;
        Ok(id)
    });
    read.metadata.title = field(&fields, "title", &mut read, |metadata| {
        let title = metadata.title.context("title must be a string")?;
        validate_title(&title)?;
        Ok(title)
    });
    let parse_date = |value: Option<String>| {
        let value = value.context("date must be a string")?;
        authored_calendar_day(&value)?;
        Ok::<_, anyhow::Error>(value)
    };
    read.metadata.created = field(&fields, "created", &mut read, |metadata| {
        parse_date(metadata.created)
    });
    read.metadata.updated = field(&fields, "updated", &mut read, |metadata| {
        parse_date(metadata.updated)
    });
    fn calendar_day(value: &str) -> &str {
        value.split_once('T').map_or(value, |(day, _)| day)
    }
    if let Err(error) = validate_date_order(
        read.metadata.created.as_deref().map(calendar_day),
        read.metadata.updated.as_deref().map(calendar_day),
    ) {
        read.metadata.updated = None;
        read.warn("updated", error);
    }
    read.metadata.tags = field(&fields, "tags", &mut read, |metadata| {
        validate_tags(&metadata.tags)?;
        Ok(metadata.tags)
    })
    .unwrap_or_default();
    read.metadata.memory = field(&fields, "memory", &mut read, |metadata| {
        let memory = metadata.memory.context("memory must be a mapping")?;
        memory.validate()?;
        Ok(memory)
    });
    // A bad tag list can hide recall/task or recall/always. Without a reliable
    // tier, leave the text searchable without classifying it as structured Memory.
    if read.warnings.iter().any(|warning| warning.field == "tags") {
        read.metadata.memory = None;
    }
    if read.metadata.memory.is_none() {
        if let Some(memory) = fields.get("memory") {
            let tags = fields.get("tags").map_or(&[][..], |value| {
                value
                    .as_sequence()
                    .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
            });
            let tagged = |values: &[&str]| {
                tags.iter()
                    .filter_map(Value::as_str)
                    .any(|tag| values.contains(&tag))
            };
            let status = memory
                .get("status")
                .cloned()
                .and_then(|value| serde_yaml_ng::from_value::<MemoryStatus>(value).ok());
            let always = tagged(&["recall/always", "recall:always"]);
            let task = tagged(&["recall/task", "recall:task"]);
            let legacy_required = memory.get("kind").and_then(Value::as_str) == Some("constraint")
                || tagged(&["preference", "preferences"]);
            read.baseline_metadata_incomplete = (always || (!task && legacy_required))
                && status.is_none_or(|status| status == MemoryStatus::Accepted);
            if read.baseline_metadata_incomplete {
                read.baseline_metadata_project = memory
                    .get("project")
                    .and_then(Value::as_str)
                    .filter(|project| validate_document_id(project).is_ok())
                    .map(str::to_owned);
            }
        }
    }
    read
}

impl ReadMetadata {
    fn warn(&mut self, field: &str, error: anyhow::Error) {
        self.warnings.push(MetadataWarning {
            field: field.to_owned(),
            reason: format!("{error:#}").chars().take(512).collect(),
        });
    }
}

/// Explicitly normalize note metadata for an application-managed write.
/// Low-level writes, restores and rename repairs deliberately do not call this.
/// Unknown YAML values and the Markdown body are preserved; YAML formatting may change.
pub fn prepare_note_metadata(content: &str, existing: Option<&str>, today: &str) -> Result<String> {
    validate_note_date(today).context("invalid stamping date")?;
    let metadata = parse_metadata(content)?;
    let old_metadata = existing.map(parse_metadata).transpose()?;
    if existing == Some(content) {
        return Ok(content.to_owned());
    }

    fn parts(content: &str) -> Result<(serde_yaml_ng::Mapping, &str)> {
        if let Some((yaml, offset)) = frontmatter(content)? {
            let value: serde_yaml_ng::Value = if yaml.trim().is_empty() {
                serde_yaml_ng::Value::Mapping(Default::default())
            } else {
                serde_yaml_ng::from_str(yaml)?
            };
            Ok((
                value
                    .as_mapping()
                    .context("frontmatter must be a mapping")?
                    .clone(),
                &content[offset..],
            ))
        } else {
            Ok((
                Default::default(),
                content.strip_prefix('\u{feff}').unwrap_or(content),
            ))
        }
    }
    let (mut fields, body) = parts(content)?;
    let created_key = serde_yaml_ng::Value::String("created".into());
    let updated_key = serde_yaml_ng::Value::String("updated".into());
    if let Some(created) = old_metadata.as_ref().and_then(|m| m.created.as_ref()) {
        ensure!(
            metadata
                .created
                .as_ref()
                .is_none_or(|value| value == created),
            "stamped updates cannot change document.created"
        );
        fields.insert(
            created_key.clone(),
            serde_yaml_ng::Value::String(created.clone()),
        );
    }

    if let Some(existing) = existing {
        let (mut previous, previous_body) = parts(existing)?;
        let mut substantive = fields.clone();
        substantive.remove(&updated_key);
        previous.remove(&updated_key);
        if substantive == previous && body == previous_body {
            return Ok(existing.to_owned());
        }
        fields.insert(updated_key, serde_yaml_ng::Value::String(today.into()));
    } else {
        if metadata.created.is_none() {
            fields.insert(
                created_key,
                serde_yaml_ng::Value::String(metadata.updated.as_deref().unwrap_or(today).into()),
            );
        }
        if metadata.updated.is_none() {
            fields.insert(updated_key, serde_yaml_ng::Value::String(today.into()));
        }
    }
    let newline = if content.starts_with("---\r\n")
        || content.starts_with("\u{feff}---\r\n")
        || (!content.starts_with("---\n") && content.contains("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    };
    let yaml = serde_yaml_ng::to_string(&fields)?;
    let yaml = if newline == "\r\n" {
        yaml.replace('\n', newline)
    } else {
        yaml
    };
    let bom = if content.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let result = format!("{bom}---{newline}{yaml}---{newline}{body}");
    parse_metadata(&result)
        .context("stamped metadata is inconsistent; provide explicit compatible dates")?;
    Ok(result)
}
