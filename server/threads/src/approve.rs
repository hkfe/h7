//! The approval flow in the thread actor. Task 14 fills it; Task 13 only
//! needs the open-ask record type.

/// One approval or question the backend is waiting on.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenAsk {
    pub request_id: String,
    pub question: bool,
}
