//! Display labels for dotted signal paths. A label never selects a signal.

/// Shortest distinguishing suffixes, in input order, keeping array indices with their fields.
///
/// Identical paths return the same full path. Distinguish those with source
/// locations or stream identities. Keep the original paths for lookup and storage.
pub fn short_labels<'a>(paths: &[&'a str]) -> Vec<&'a str> {
    // In reversed component order only the two neighbors can share the longest suffix.
    let mut order: Vec<_> = (0..paths.len()).collect();
    order.sort_unstable_by(|&a, &b| paths[a].rsplit('.').cmp(paths[b].rsplit('.')));
    let mut shared = vec![0; paths.len()];
    for pair in order.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let count = paths[a]
            .rsplit('.')
            .zip(paths[b].rsplit('.'))
            .take_while(|(l, r)| l == r)
            .count();
        shared[a] = shared[a].max(count);
        shared[b] = count;
    }
    paths
        .iter()
        .zip(shared)
        .map(|(&path, n)| {
            path.rmatch_indices('.')
                .nth(n)
                .map_or(path, |(i, _)| &path[i + 1..])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::short_labels;

    #[test]
    fn suffixes_keep_indices_and_expand_only_collisions() {
        let paths = [
            "A.axes.yaw.angle",
            "A.axes.pitch.angle",
            "B.axes.yaw.angle",
            "A.motors[0].电流",
            "A.motors[1].电流",
            "A.speed",
            "A.site",
            "A.site",
            "angle",
        ];
        assert_eq!(
            short_labels(&paths),
            [
                "A.axes.yaw.angle",
                "pitch.angle",
                "B.axes.yaw.angle",
                "motors[0].电流",
                "motors[1].电流",
                "speed",
                "A.site",
                "A.site",
                "angle"
            ]
        );
        assert!(short_labels(&[]).is_empty());
    }
}
