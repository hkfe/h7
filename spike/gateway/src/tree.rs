//! Stub.
use spike_core::{Address, pb};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Delta {
    pub addr: String,
    pub prop: String,
    pub value: serde_json::Value,
    pub seq: u64,
}

#[derive(Default)]
pub struct StateTree;

impl StateTree {
    pub fn apply(&mut self, _thread: &Address, _e: &pb::LogEntry) -> Vec<Delta> {
        todo!()
    }
    pub fn snapshot(&self, _pattern: &str) -> Vec<Delta> {
        todo!()
    }
    pub fn version(&self) -> u64 {
        todo!()
    }
}
