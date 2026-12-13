use crate::envelope::Envelope;
use crate::node::{ParentNode, RTreeNode};
use crate::object::RTreeObject;
use crate::params::RTreeParams;
use crate::point::Point;

#[cfg(not(test))]
use alloc::{vec, vec::Vec};

#[allow(unused_imports)] // Import is required when building without std
use num_traits::Float;

use super::cluster_group_iterator::{calculate_number_of_clusters_on_axis, ClusterGroupIterator};

/// Builds a subtree whose leaves are `depth` levels below it. Where the clusters of a node get
/// different depths on their own (some just above `MAX_SIZE` elements, others not), the depth
/// passed down keeps all leaves on the same level; the deeper clusters end up as nodes with a
/// few more than `MAX_SIZE` children instead.
fn bulk_load_recursive<T, Params>(mut elements: Vec<T>, depth: usize) -> ParentNode<T>
where
    T: RTreeObject,
    <T::Envelope as Envelope>::Point: Point,
    Params: RTreeParams,
{
    if depth <= 1 {
        // Reached leaf level. Shrink excess capacity so the in-place collect
        // (which reuses the allocation when size_of::<T> == size_of::<RTreeNode<T>>)
        // doesn't preserve a massively over-sized buffer in the final tree node.
        elements.shrink_to_fit();
        let elements: Vec<_> = elements.into_iter().map(RTreeNode::Leaf).collect();
        return ParentNode::new_parent(elements);
    }
    let number_of_clusters_on_axis =
        calculate_number_of_clusters_on_axis::<T, Params>(elements.len()).max(2);

    let iterator = PartitioningTask::<_, Params> {
        number_of_clusters_on_axis,
        subtree_depth: depth - 1,
        work_queue: vec![PartitioningState {
            current_axis: <T::Envelope as Envelope>::Point::DIMENSIONS,
            elements,
        }],
        _params: Default::default(),
    };
    ParentNode::new_parent(iterator.collect())
}

/// Represents a partitioning task that still needs to be done.
///
/// A partitioning iterator will take this item from its work queue and start partitioning "elements"
/// along "current_axis" .
struct PartitioningState<T: RTreeObject> {
    elements: Vec<T>,
    current_axis: usize,
}

/// Successively partitions the given elements into  cluster groups and finally into clusters.
struct PartitioningTask<T: RTreeObject, Params: RTreeParams> {
    work_queue: Vec<PartitioningState<T>>,
    number_of_clusters_on_axis: usize,
    subtree_depth: usize,
    _params: core::marker::PhantomData<Params>,
}

impl<T: RTreeObject, Params: RTreeParams> Iterator for PartitioningTask<T, Params> {
    type Item = RTreeNode<T>;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(next) = self.work_queue.pop() {
            let PartitioningState {
                elements,
                current_axis,
            } = next;
            if current_axis == 0 {
                // Partitioning finished successfully on all axis. The remaining cluster forms a new node
                let data = bulk_load_recursive::<_, Params>(elements, self.subtree_depth);
                return RTreeNode::Parent(data).into();
            } else {
                // The cluster group needs to be partitioned further along the next axis
                let iterator = ClusterGroupIterator::new(
                    elements,
                    self.number_of_clusters_on_axis,
                    current_axis - 1,
                );
                self.work_queue
                    .extend(iterator.map(|slab| PartitioningState {
                        elements: slab,
                        current_axis: current_axis - 1,
                    }));
            }
        }
        None
    }
}

/// A multi dimensional implementation of the OMT bulk loading algorithm.
///
/// See http://ceur-ws.org/Vol-74/files/FORUM_18.pdf
pub fn bulk_load_sequential<T, Params>(elements: Vec<T>) -> ParentNode<T>
where
    T: RTreeObject,
    <T::Envelope as Envelope>::Point: Point,
    Params: RTreeParams,
{
    let depth = shallowest_leaf_depth::<T, Params>(elements.len());
    bulk_load_recursive::<_, Params>(elements, depth)
}

/// The depth of the shallowest leaf of the tree the partitioning builds from `len` elements when
/// every cluster decides on its own whether it is a leaf (`len <= MAX_SIZE`). The sizes of the
/// clusters depend on the number of elements only, so this needs no elements.
fn shallowest_leaf_depth<T, Params>(len: usize) -> usize
where
    T: RTreeObject,
    Params: RTreeParams,
{
    if len <= Params::MAX_SIZE {
        return 1;
    }
    let clusters_on_axis = calculate_number_of_clusters_on_axis::<T, Params>(len).max(2);
    let axes = <T::Envelope as Envelope>::Point::DIMENSIONS;
    1 + shallowest_leaf_depth_of_slabs::<T, Params>(len, clusters_on_axis, axes)
}

/// The same for the clusters `ClusterGroupIterator` slices `len` elements into along the
/// remaining `axes`: slabs of `ceil(len / clusters_on_axis)` elements and a last one with the
/// rest. All but the last slab have the same size, so it suffices to look at one of them.
fn shallowest_leaf_depth_of_slabs<T, Params>(
    len: usize,
    clusters_on_axis: usize,
    axes: usize,
) -> usize
where
    T: RTreeObject,
    Params: RTreeParams,
{
    if axes == 0 {
        return shallowest_leaf_depth::<T, Params>(len);
    }
    let slab = len.div_ceil(clusters_on_axis);
    let rest = len - (len.div_ceil(slab) - 1) * slab;
    let depth = shallowest_leaf_depth_of_slabs::<T, Params>(slab, clusters_on_axis, axes - 1);
    if rest == slab {
        depth
    } else {
        depth.min(shallowest_leaf_depth_of_slabs::<T, Params>(
            rest,
            clusters_on_axis,
            axes - 1,
        ))
    }
}


