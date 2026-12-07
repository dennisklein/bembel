//! List answers. See `design/contract#pagination`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::limits;
use crate::problem::Problem;

/// One page of a list. Only `next_page_token: null` ends the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_page_token: Option<String>,
    /// The total, when the call asks for `count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
}

impl<T> Page<T> {
    /// A list that fits on one page.
    pub fn complete(items: Vec<T>) -> Self {
        Self {
            items,
            next_page_token: None,
            count: None,
        }
    }
}

/// The page parameters of a list call. An unknown parameter is an error.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PageParams {
    /// The items on one page: 100 by default, at most 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_size: Option<u32>,
    /// The `next_page_token` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_token: Option<String>,
}

impl PageParams {
    /// The page size of the call: 100 by default, at most 1000.
    pub fn size(&self) -> Result<u32, Problem> {
        match self.page_size {
            None => Ok(limits::PAGE_SIZE_DEFAULT),
            Some(n) if (1..=limits::PAGE_SIZE_MAX).contains(&n) => Ok(n),
            Some(_) => Err(Problem::invalid_request("page_size is from 1 to 1000")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_size_limits() {
        assert_eq!(PageParams::default().size().unwrap(), 100);
        let big = PageParams {
            page_size: Some(1001),
            page_token: None,
        };
        assert_eq!(big.size().unwrap_err().status, 400);
        let json = serde_json::to_value(Page::complete(vec![1, 2])).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"items": [1, 2], "next_page_token": null})
        );
        // A misspelt parameter is an error, not a silent default.
        let typo = serde_json::from_value::<PageParams>(serde_json::json!({"page_sise": 10}));
        assert!(typo.is_err());
    }
}
