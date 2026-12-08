//! Chart data for Chalk Canvas.
//!
//! Applications return plain data. Canvas decides how to draw it, so a chart can change from a
//! bar to a line in the UI document without touching application logic.
//!
//! ```ignore
//! let data = Chart::new()
//!     .labels(["Mon", "Tue", "Wed"])
//!     .series("Spent", [12.0, 30.5, 8.0])
//!     .series("Budget", [20.0, 20.0, 20.0])
//!     .to_json();
//! ```
//! In the UI document: `{"type": "chart", "kind": "bar", "data": "{{model.spending}}"}`.

use crate::json::Json;

#[derive(Clone, Debug, Default)]
pub struct Chart {
    labels: Vec<String>,
    series: Vec<(String, Vec<f64>)>,
}

impl Chart {
    pub fn new() -> Chart {
        Chart::default()
    }

    /// The x-axis labels (or the slice names of a pie chart).
    pub fn labels<I, S>(mut self, labels: I) -> Chart
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.labels = labels.into_iter().map(Into::into).collect();
        self
    }

    /// One data series. A pie chart uses the first series only.
    pub fn series<I>(mut self, name: &str, values: I) -> Chart
    where
        I: IntoIterator<Item = f64>,
    {
        self.series.push((name.to_string(), values.into_iter().collect()));
        self
    }

    /// Builds a one-series chart from `(label, value)` pairs.
    pub fn from_pairs<I, S>(name: &str, pairs: I) -> Chart
    where
        I: IntoIterator<Item = (S, f64)>,
        S: Into<String>,
    {
        let mut c = Chart::new();
        let mut values = Vec::new();
        for (label, value) in pairs {
            c.labels.push(label.into());
            values.push(value);
        }
        c.series.push((name.to_string(), values));
        c
    }

    pub fn to_json(&self) -> Json {
        let mut out = Json::obj();
        out.set("labels", self.labels.clone());
        let mut series = Json::arr();
        for (name, values) in &self.series {
            let mut s = Json::obj();
            s.set("name", name.as_str());
            s.set("values", values.clone());
            series.push(s);
        }
        out.set("series", series);
        out
    }
}

impl From<Chart> for Json {
    fn from(c: Chart) -> Json {
        c.to_json()
    }
}
