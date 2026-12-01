//! Decoded column values, used to sort rows.

use std::cmp::Ordering;

use bytes::Bytes;
use pgdog_postgres_types::{DataType, Datum, Float, NumericSortKey};

use crate::{
    frontend::router::parser::OrderBy,
    net::{
        Decoder,
        messages::{DataRow, Vector},
    },
};

/// Value of one `ORDER BY` column.
#[derive(Debug)]
pub(super) enum SortKey {
    /// Placement depends on the `ORDER BY` clause.
    Null,
    /// NUMERIC of any size.
    Numeric(NumericSortKey),
    /// Distance to the vector in the `ORDER BY` clause.
    Distance(Float),
    /// All other data types.
    Value(Datum),
    /// We don't know how to decode this value. Sorted separately, by its bytes:
    /// the sorting algorithm requires a total order between all values.
    Raw(Bytes),
}

impl SortKey {
    /// Decode the sort key of a row. Columns must have a known index.
    pub(super) fn row(row: &DataRow, columns: &[OrderBy], decoder: &Decoder) -> Vec<Self> {
        columns
            .iter()
            .map(|column| Self::new(row, column, decoder))
            .collect()
    }

    fn new(row: &DataRow, column: &OrderBy, decoder: &Decoder) -> Self {
        let Some((index, data)) = column
            .index()
            .and_then(|index| Some((index, row.get_raw(index)?)))
        else {
            return Self::Null;
        };

        if data.is_null {
            return Self::Null;
        }

        let raw = || Self::Raw(data.data.clone());

        let numeric = decoder
            .row_description()
            .field(index)
            .is_some_and(|field| field.data_type() == DataType::Numeric);

        if numeric {
            return NumericSortKey::decode(&data.data, decoder.get_format(index))
                .map_or_else(|_| raw(), Self::Numeric);
        }

        let Ok(Some(value)) = row.get_column(index, decoder) else {
            return raw();
        };

        if let OrderBy::AscVectorL2(_, vector) = column {
            return Vector::try_from(value.value).map_or_else(
                |_| raw(),
                |value| Self::Distance(Float(value.distance_l2(vector))),
            );
        }

        match value.value {
            Datum::Null => Self::Null,
            Datum::Unknown(bytes) => Self::Raw(bytes),
            value => Self::Value(value),
        }
    }

    /// Compare rows by each column, until one of them is different.
    pub(super) fn cmp_rows(left: &[Self], right: &[Self], columns: &[OrderBy]) -> Ordering {
        columns
            .iter()
            .zip(left.iter().zip(right))
            .map(|(column, (left, right))| left.cmp_column(right, column))
            .find(|ordering| ordering.is_ne())
            .unwrap_or(Ordering::Equal)
    }

    fn cmp_column(&self, other: &Self, column: &OrderBy) -> Ordering {
        let null = if column.nulls_first() {
            Ordering::Less
        } else {
            Ordering::Greater
        };

        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Null, _) => null,
            (_, Self::Null) => null.reverse(),
            (left, right) if column.asc() => left.cmp_value(right),
            (left, right) => right.cmp_value(left),
        }
    }

    fn cmp_value(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Numeric(left), Self::Numeric(right)) => left.cmp(right),
            (Self::Distance(left), Self::Distance(right)) => left.cmp(right),
            (Self::Value(left), Self::Value(right)) => {
                left.partial_cmp(right).unwrap_or(Ordering::Equal)
            }
            (Self::Raw(left), Self::Raw(right)) => left.cmp(right),
            (Self::Raw(_), _) => Ordering::Greater,
            (_, Self::Raw(_)) => Ordering::Less,
            // All values in a column have the same data type.
            _ => Ordering::Equal,
        }
    }
}
