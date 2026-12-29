//! Non-undoable cleanup runs outside the interactive transfer queue. Each
//! batch is authorized and journaled by the caller, which holds the producer lock.
//! Ordering is significant — invalidate compiler state before removing objects.
pub fn run_storage_batches<T: Sync>(
    entries: &[T],
    mut execute: impl FnMut(&[T]) -> Result<(), String> + Send,
) -> Result<(), String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("quickthorn-storage-cleanup".into())
            .spawn_scoped(scope, move || {
                for batch in entries.chunks(256) {
                    execute(batch)?;
                    std::thread::yield_now();
                }
                Ok(())
            })
            .map_err(|error| error.to_string())?
            .join()
            .map_err(|_| "Storage worker interrupted. Review the last checkpoint.".to_owned())?
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn large_cleanup_is_bounded_and_stops_at_first_rejected_batch() {
        let files = (0..200_003usize).collect::<Vec<_>>();
        let mut next = 0;
        let mut batches = 0;
        super::run_storage_batches(&files, |batch| {
            assert_eq!(batch[0], next);
            assert!(batch.len() <= 256);
            next += batch.len();
            batches += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(next, files.len());
        assert_eq!(batches, files.len().div_ceil(256));
        let mut calls = 0;
        let result = super::run_storage_batches(&files, |_| {
            calls += 1;
            if calls == 2 {
                return Err("cancelled".into());
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(calls, 2);
    }
}
