//! Summary statistics of a set of counts.

use serde::Serialize;

/// Minimum, maximum, average and quartiles of a set of counts. Quartiles use
/// linear interpolation, like pandas' default `quantile`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Statistics {
    pub minimum: usize,
    pub maximum: usize,
    pub average: f64,
    pub first_quartile: f64,
    pub median: f64,
    pub third_quartile: f64,
}

impl Statistics {
    /// `None` for an empty set.
    pub fn from_values(values: impl IntoIterator<Item = usize>) -> Option<Self> {
        let mut values: Vec<usize> = values.into_iter().collect();
        values.sort_unstable();
        let (&minimum, &maximum) = (values.first()?, values.last()?);
        Some(Self {
            minimum,
            maximum,
            average: values.iter().sum::<usize>() as f64 / values.len() as f64,
            first_quartile: quantile(&values, 0.25),
            median: quantile(&values, 0.5),
            third_quartile: quantile(&values, 0.75),
        })
    }
}

/// Linear interpolation between closest ranks; `sorted` must be non-empty and ascending.
fn quantile(sorted: &[usize], fraction: f64) -> f64 {
    let position = (sorted.len() - 1) as f64 * fraction;
    let lower = position.floor() as usize;
    let upper = position.ceil() as usize;
    let weight = position - lower as f64;
    sorted[lower] as f64 + (sorted[upper] as f64 - sorted[lower] as f64) * weight
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quartiles_interpolate_linearly() {
        let statistics = Statistics::from_values([2, 1, 1, 1]).expect("non-empty");
        assert_eq!((statistics.minimum, statistics.maximum), (1, 2));
        assert_eq!(statistics.average, 1.25);
        assert_eq!(
            (
                statistics.first_quartile,
                statistics.median,
                statistics.third_quartile
            ),
            (1.0, 1.0, 1.25)
        );
        assert_eq!(Statistics::from_values([]), None);
    }
}
