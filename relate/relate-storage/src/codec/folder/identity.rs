use relate_core::{PropertyMap, Result};

use super::super::convert::props_to_cypher_json;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RelKey<'a> {
    start: &'a str,
    rel_type: &'a str,
    end: &'a str,
    props: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct RelIdentity {
    pub(super) start: String,
    pub(super) rel_type: String,
    pub(super) end: String,
    pub(super) ordinal: usize,
}

impl RelIdentity {
    pub(super) fn encode(start: &str, rel_type: &str, end: &str, ordinal: usize) -> String {
        serde_json::to_string(&(start, rel_type, end, ordinal))
            .expect("strings and an integer always serialize")
    }

    pub(super) fn parse(raw: &str) -> Option<Self> {
        let (start, rel_type, end, ordinal) = serde_json::from_str(raw).ok()?;
        Some(Self {
            start,
            rel_type,
            end,
            ordinal,
        })
    }
}

impl<'a> RelKey<'a> {
    pub(super) fn new(
        start: &'a str,
        rel_type: &'a str,
        end: &'a str,
        props: &PropertyMap,
    ) -> Result<Self> {
        let mut json = serde_json::Value::Object(props_to_cypher_json(props)?);
        json.sort_all_objects();
        Ok(Self {
            start,
            rel_type,
            end,
            props: json.to_string(),
        })
    }

    pub(super) fn rel_type(&self) -> &'a str {
        self.rel_type
    }

    fn triple(&self) -> (&'a str, &'a str, &'a str) {
        (self.start, self.rel_type, self.end)
    }

    fn identity(&self, ordinal: usize) -> String {
        RelIdentity::encode(self.start, self.rel_type, self.end, ordinal)
    }
}

pub(super) fn rel_identities(rels: &[&RelKey<'_>]) -> Vec<String> {
    let mut order: Vec<usize> = (0..rels.len()).collect();
    order.sort_by(|&a, &b| rels[a].cmp(rels[b]).then(a.cmp(&b)));
    let mut identities = vec![String::new(); rels.len()];
    for run in order.chunk_by(|&a, &b| rels[a].triple() == rels[b].triple()) {
        for (ordinal, &index) in run.iter().enumerate() {
            identities[index] = rels[index].identity(ordinal);
        }
    }
    identities
}
