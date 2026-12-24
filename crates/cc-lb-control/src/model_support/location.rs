//! Which Vertex locations serve a publisher model. This evidence orders the
//! locations of one upstream and never excludes the upstream itself.
use std::collections::BTreeMap;

use cc_lb_storage_api::UpstreamRecord;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{ModelSupport, TTL, binding};

/// Callers choose model names, so remember only a bounded number of rejections.
const MAX_REJECTIONS: usize = 256;

/// Preference for sending a model to a location, best first.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum LocationSupport {
    /// Listed there, or nothing is known.
    Possible,
    /// Absent from a fresh catalog. Catalogs are incomplete, so this only
    /// lowers the preference.
    Unlisted,
    /// The location itself recently answered that it does not serve the model.
    Rejected,
}

/// What a request does with a model. A location can refuse one operation on a
/// model and serve another, so a rejection speaks only for its own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocationOperation {
    /// `generateContent` and `streamGenerateContent`.
    Generate,
    CountTokens,
    GetModel,
    Live,
}

/// One publisher model in a location catalog.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ListedModel {
    /// Model ID without a resource prefix.
    pub id: String,
    /// `versionId` as Vertex reported it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Value>,
}

/// Reads a complete `publishers.models.list` result. An unexpected entry
/// invalidates the catalog, because its absence would count as evidence.
pub fn parse_vertex_catalog(body: &Value) -> Option<Vec<ListedModel>> {
    body.get("publisherModels")?
        .as_array()?
        .iter()
        .map(|row| {
            let id = row
                .get("name")?
                .as_str()?
                .strip_prefix("publishers/google/models/")
                .filter(|id| !id.is_empty() && !id.contains('/'))?;
            Some(ListedModel {
                id: id.to_owned(),
                version: row.get("versionId").cloned(),
            })
        })
        .collect()
}

/// The deduplicated models of an upstream's allowed locations.
pub struct VertexListing {
    /// Identifies the upstream configuration and every listed row. Rejections
    /// do not change it.
    pub digest: [u8; 8],
    /// Every listed model, primary location first. The flag is false when all
    /// locations that list the model are known not to have it.
    pub models: Vec<(ListedModel, bool)>,
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct LocationEvidence {
    catalogs: BTreeMap<String, (u64, Vec<ListedModel>)>,
    #[serde(skip)]
    rejections: Vec<Rejection>,
}

struct Rejection {
    location: String,
    model: String,
    operation: LocationOperation,
    expires: u64,
}

impl LocationEvidence {
    pub(super) fn newest(&self) -> u64 {
        self.catalogs.values().map(|v| v.0).max().unwrap_or(0)
    }

    pub(super) fn merge_catalogs(&mut self, other: Self) {
        for (location, catalog) in other.catalogs {
            if self.catalogs.get(&location).is_none_or(|v| v.0 < catalog.0) {
                self.catalogs.insert(location, catalog);
            }
        }
    }

    fn fresh_catalog(&self, location: &str, now: u64) -> Option<&[ListedModel]> {
        self.catalogs
            .get(location)
            .filter(|(at, _)| now.saturating_sub(*at) < TTL)
            .map(|(_, models)| models.as_slice())
    }

    fn rejected(
        &self,
        location: &str,
        model: &str,
        operation: LocationOperation,
        now: u64,
    ) -> bool {
        self.rejections.iter().any(|entry| {
            entry.expires > now
                && entry.location == location
                && entry.model == model
                && entry.operation == operation
        })
    }

    /// Whether the location lacks the model altogether. A client can call any
    /// model with an operation it never supported, so that alone is no proof.
    fn missing(&self, location: &str, model: &str, now: u64) -> bool {
        let rejected = |operation| self.rejected(location, model, operation, now);
        rejected(LocationOperation::GetModel)
            || (rejected(LocationOperation::Generate) && rejected(LocationOperation::Live))
    }
}

impl ModelSupport {
    /// Records that `location` answered that it does not serve `model`.
    pub fn observe_location_rejection(
        &self,
        record: &UpstreamRecord,
        location: &str,
        model: &str,
        operation: LocationOperation,
        now: u64,
    ) {
        self.update(record, |slot| {
            let rejections = &mut slot.locations.rejections;
            rejections.retain(|entry| {
                entry.expires > now
                    && !(entry.location == location
                        && entry.model == model
                        && entry.operation == operation)
            });
            // Entries are appended with a constant lifetime, so the first one
            // expires first.
            if rejections.len() == MAX_REJECTIONS {
                rejections.remove(0);
            }
            rejections.push(Rejection {
                location: location.to_owned(),
                model: model.to_owned(),
                operation,
                expires: now.saturating_add(TTL),
            });
        });
    }

    /// Stores the complete catalog of one location.
    pub fn observe_location_catalog(
        &self,
        record: &UpstreamRecord,
        location: &str,
        models: Vec<ListedModel>,
        now: u64,
    ) {
        self.update(record, |slot| {
            let catalogs = &mut slot.locations.catalogs;
            if catalogs.get(location).is_none_or(|v| v.0 <= now) {
                catalogs.insert(location.to_owned(), (now, models));
            }
        });
    }

    /// Rates each of `locations` for `model`, in order.
    pub fn assess_locations<'l>(
        &self,
        record: &UpstreamRecord,
        locations: impl Iterator<Item = &'l str>,
        model: &str,
        operation: LocationOperation,
        now: u64,
    ) -> Vec<LocationSupport> {
        let slot = self
            .entries
            .get(&record.id)
            .filter(|slot| slot.binding() == binding(record));
        locations
            .map(|location| {
                let Some(slot) = &slot else {
                    return LocationSupport::Possible;
                };
                let evidence = &slot.locations;
                if evidence.rejected(location, model, operation, now) {
                    LocationSupport::Rejected
                } else if evidence
                    .fresh_catalog(location, now)
                    .is_some_and(|models| !models.iter().any(|listed| listed.id == model))
                {
                    LocationSupport::Unlisted
                } else {
                    LocationSupport::Possible
                }
            })
            .collect()
    }

    /// Merges the fresh catalogs of the allowed locations. Returns `None`
    /// until the primary location has one, because a union without it would
    /// hide models that the primary serves.
    pub fn vertex_listing(&self, record: &UpstreamRecord, now: u64) -> Option<VertexListing> {
        let slot = self.entries.get(&record.id)?;
        if slot.binding() != binding(record) {
            return None;
        }
        let evidence = &slot.locations;
        let config = record.vertex.as_ref()?;
        evidence.fresh_catalog(config.locations().next()?, now)?;
        let mut positions = std::collections::HashMap::new();
        let mut models: Vec<(ListedModel, bool)> = Vec::new();
        for location in config.locations() {
            for listed in evidence.fresh_catalog(location, now).unwrap_or_default() {
                let served = !evidence.missing(location, &listed.id, now);
                match positions.entry(listed.id.as_str()) {
                    std::collections::hash_map::Entry::Occupied(at) => {
                        let entry: &mut (ListedModel, bool) = &mut models[*at.get()];
                        entry.1 |= served;
                    }
                    std::collections::hash_map::Entry::Vacant(at) => {
                        at.insert(models.len());
                        models.push((listed.clone(), served));
                    }
                }
            }
        }
        let mut hasher = Sha256::new();
        hasher.update(record.id.as_bytes());
        let (revision, generation, owner_epoch) = binding(record);
        for part in [revision, generation, owner_epoch] {
            hasher.update(part.to_be_bytes());
        }
        for (model, _) in &models {
            let version = model.version.as_ref().map(Value::to_string);
            hasher.update([u8::from(version.is_some())]);
            for field in [model.id.as_str(), version.as_deref().unwrap_or_default()] {
                hasher.update((field.len() as u64).to_be_bytes());
                hasher.update(field.as_bytes());
            }
        }
        let mut digest = [0; 8];
        digest.copy_from_slice(&hasher.finalize()[..8]);
        Some(VertexListing { digest, models })
    }
}
