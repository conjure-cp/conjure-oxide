mod array;
mod bubble;
mod comparison;
mod components;
mod flatten;
mod generator;
mod indexed_flatten;
mod remove_dimension;
mod slice;
mod to_list;
pub use array::MatrixArray;
pub use components::MatrixComponents;
pub(crate) use components::{
    try_index_matrix_components, try_lower_const_unsafe_index_matrix_components,
};
pub(crate) use generator::lower_nested_generators;
pub(crate) use slice::expand_slice;
