//! Coordinates reference and target work through an ordered RCA Store.

// Rust guideline compliant 2026-06-24

use std::future::{Future, pending};

use rca::{Effect, Reduce, Reducer, Store, TokioRuntime};

type WorkerResult<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Idle,
    Running,
    Cancelled,
    Compared(bool),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State<R, T> {
    generation: u64,
    seed: u64,
    status: Status,
    reference: Option<WorkerResult<R>>,
    target: Option<WorkerResult<T>>,
}

impl<R, T> State<R, T> {
    fn idle() -> Self {
        Self {
            generation: 0,
            seed: 0,
            status: Status::Idle,
            reference: None,
            target: None,
        }
    }
}

#[derive(Debug)]
enum Action<R, T> {
    Start { seed: u64 },
    Cancel { generation: u64 },
    Reference(u64, WorkerResult<R>),
    Target(u64, WorkerResult<T>),
}

fn lifecycle<R, T>(
    mut launch: impl FnMut(u64) -> Effect<Action<R, T>> + Send,
    compare: fn(&R, &T) -> bool,
) -> impl Reducer<State = State<R, T>, Action = Action<R, T>> + Send
where
    R: Clone,
    T: Clone,
{
    Reduce::new(move |state: &mut State<R, T>, action: &Action<R, T>, _| {
        match action {
            Action::Start { seed } if state.status != Status::Running => {
                state.generation = state.generation.checked_add(1).expect("run ID exhausted");
                state.seed = *seed;
                state.status = Status::Running;
                state.reference = None;
                state.target = None;
                return launch(state.generation);
            }
            Action::Cancel { generation }
                if state.status == Status::Running && state.generation == *generation =>
            {
                // External workers still own their resources and must finish draining them.
                state.status = Status::Cancelled;
            }
            Action::Reference(id, result)
                if state.status == Status::Running
                    && state.generation == *id
                    && state.reference.is_none() =>
            {
                state.reference = Some(result.clone());
            }
            Action::Target(id, result)
                if state.status == Status::Running
                    && state.generation == *id
                    && state.target.is_none() =>
            {
                state.target = Some(result.clone());
            }
            _ => return Effect::none(),
        }
        if let (Some(reference), Some(target)) = (&state.reference, &state.target) {
            state.status = match (reference, target) {
                (Ok(reference), Ok(target)) => Status::Compared(compare(reference, target)),
                _ => Status::Failed,
            };
        }
        Effect::none()
    })
}

fn collect<R: Send + 'static, T: Send + 'static>(
    generation: u64,
    reference: impl Future<Output = WorkerResult<R>> + Send + 'static,
    target: impl Future<Output = WorkerResult<T>> + Send + 'static,
) -> Effect<Action<R, T>> {
    Effect::merge([
        Effect::future(async move { Some(Action::Reference(generation, reference.await)) }),
        Effect::future(async move { Some(Action::Target(generation, target.await)) }),
    ])
}

async fn worker<T: Send + 'static>(
    work: impl FnOnce() -> WorkerResult<T> + Send + 'static,
) -> WorkerResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

/// Runs two workers and returns their evidence and comparison in role order.
///
/// Each worker must return only after its output is ready to inspect.
/// Use [`run_until_cancelled`] inside an existing Tokio runtime.
///
/// # Errors
///
/// Returns an error for worker, executor or Store failures.
pub fn run<R: Clone + Send + 'static, T: Clone + Send + 'static>(
    seed: u64,
    reference: impl FnOnce() -> WorkerResult<R> + Send + 'static,
    target: impl FnOnce() -> WorkerResult<T> + Send + 'static,
    compare: fn(&R, &T) -> bool,
) -> Result<(R, T, bool), String> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err("use run_until_cancelled inside a Tokio runtime".into());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .map_err(|error| error.to_string())?
        .block_on(run_until_cancelled(
            seed,
            reference,
            target,
            compare,
            pending(),
        ))
}

/// Runs both workers, accepts cancellation and waits for worker completion.
///
/// Requires an active Tokio runtime with timers enabled. Once cancellation
/// commits, late results cannot complete the cancelled run. The caller should
/// await the returned future so both workers can finish.
///
/// # Errors
///
/// Returns an error if cancellation commits first, a worker fails, or RCA
/// cannot start or finish the run.
pub async fn run_until_cancelled<R: Clone + Send + 'static, T: Clone + Send + 'static>(
    seed: u64,
    reference: impl FnOnce() -> WorkerResult<R> + Send + 'static,
    target: impl FnOnce() -> WorkerResult<T> + Send + 'static,
    compare: fn(&R, &T) -> bool,
    cancelled: impl Future<Output = ()>,
) -> Result<(R, T, bool), String> {
    let mut workers = Some((reference, target));
    let feature = lifecycle(
        move |id| {
            let (reference, target) = workers.take().expect("single-run Store started twice");
            collect(id, worker(reference), worker(target))
        },
        compare,
    );
    let runtime = TokioRuntime::current().map_err(|error| error.to_string())?;
    let store = Store::new(State::idle(), feature, runtime);
    let task = store
        .send(Action::Start { seed })
        .await
        .map_err(|e| e.to_string())?;
    let generation = store
        .read(|state| state.generation)
        .await
        .map_err(|e| e.to_string())?;
    tokio::select! {
        () = task.finish() => {},
        () = cancelled => {
            store.send(Action::Cancel { generation }).await.map_err(|e| e.to_string())?.finish().await;
            task.finish().await;
        }
    }
    let state = store.read(Clone::clone).await.map_err(|e| e.to_string())?;
    store.shutdown().await.map_err(|e| e.to_string())?;
    match (state.status, state.reference, state.target) {
        (Status::Compared(matches), Some(Ok(reference)), Some(Ok(target))) => {
            Ok((reference, target, matches))
        }
        (Status::Cancelled, _, _) => Err("run cancelled".into()),
        (Status::Failed, Some(Err(reference)), Some(Err(target))) => {
            Err(format!("reference: {reference}; target: {target}"))
        }
        (Status::Failed, Some(Err(error)), _) => Err(format!("reference: {error}")),
        (Status::Failed, _, Some(Err(error))) => Err(format!("target: {error}")),
        _ => Err("run finished without a pair of worker results".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rca::TestStore;
    use tokio::sync::oneshot;

    use super::{
        Action, State, Status, WorkerResult, collect, lifecycle, run, run_until_cancelled,
    };

    fn drive<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn gated() -> (
        oneshot::Sender<u32>,
        impl Future<Output = WorkerResult<u32>>,
    ) {
        let (send, receive) = oneshot::channel();
        (
            send,
            async move { receive.await.map_err(|e| e.to_string()) },
        )
    }

    #[test]
    fn receives_either_completion_order_before_comparing() {
        for target_first in [false, true] {
            drive(async {
                let (send_reference, reference) = gated();
                let (send_target, target) = gated();
                let mut pair = Some((reference, target));
                let feature = lifecycle(
                    move |id| {
                        let (reference, target) = pair.take().unwrap();
                        collect(id, reference, target)
                    },
                    u32::eq,
                );
                let mut store = TestStore::new(State::idle(), feature);
                let _start = store
                    .send_with(Action::Start { seed: 42 }, |state| {
                        state.generation = 1;
                        state.seed = 42;
                        state.status = Status::Running;
                    })
                    .await
                    .unwrap();
                if target_first {
                    send_target.send(8).unwrap();
                    let _receipt = store
                        .receive_with(
                            |a| matches!(a, Action::Target(1, Ok(8))),
                            |s| {
                                s.target = Some(Ok(8));
                            },
                        )
                        .await
                        .unwrap();
                    send_reference.send(7).unwrap();
                    let _receipt = store
                        .receive_with(
                            |a| matches!(a, Action::Reference(1, Ok(7))),
                            |s| {
                                s.reference = Some(Ok(7));
                                s.status = Status::Compared(false);
                            },
                        )
                        .await
                        .unwrap();
                } else {
                    send_reference.send(7).unwrap();
                    let _receipt = store
                        .receive_with(
                            |a| matches!(a, Action::Reference(1, Ok(7))),
                            |s| {
                                s.reference = Some(Ok(7));
                            },
                        )
                        .await
                        .unwrap();
                    send_target.send(8).unwrap();
                    let _receipt = store
                        .receive_with(
                            |a| matches!(a, Action::Target(1, Ok(8))),
                            |s| {
                                s.target = Some(Ok(8));
                                s.status = Status::Compared(false);
                            },
                        )
                        .await
                        .unwrap();
                }
                store.finish().await.unwrap();
            });
        }
    }

    #[test]
    fn late_worker_result_cannot_complete_same_seed_restart() {
        drive(async {
            let (send_old_ref, old_reference) = gated();
            let (send_old_target, old_target) = gated();
            let (send_new_ref, new_reference) = gated();
            let (send_new_target, new_target) = gated();
            let mut jobs = [(old_reference, old_target), (new_reference, new_target)].into_iter();
            let feature = lifecycle(
                move |id| {
                    let (reference, target) = jobs.next().unwrap();
                    collect(id, reference, target)
                },
                u32::eq,
            );
            let mut store = TestStore::new(State::idle(), feature);
            let _old = store
                .send_with(Action::Start { seed: 42 }, |state| {
                    state.generation = 1;
                    state.seed = 42;
                    state.status = Status::Running;
                })
                .await
                .unwrap();
            send_old_ref.send(7).unwrap();
            let _receipt = store
                .receive_with(
                    |a| matches!(a, Action::Reference(1, Ok(7))),
                    |s| {
                        s.reference = Some(Ok(7));
                    },
                )
                .await
                .unwrap();
            let _receipt = store
                .send_with(Action::Cancel { generation: 1 }, |s| {
                    s.status = Status::Cancelled;
                })
                .await
                .unwrap();
            let _new = store
                .send_with(Action::Start { seed: 42 }, |state| {
                    state.generation = 2;
                    state.reference = None;
                    state.status = Status::Running;
                })
                .await
                .unwrap();
            send_new_ref.send(9).unwrap();
            let _receipt = store
                .receive_with(
                    |a| matches!(a, Action::Reference(2, Ok(9))),
                    |s| {
                        s.reference = Some(Ok(9));
                    },
                )
                .await
                .unwrap();
            send_old_target.send(7).unwrap();
            let _receipt = store
                .receive(|a| matches!(a, Action::Target(1, Ok(7))))
                .await
                .unwrap();
            send_new_target.send(9).unwrap();
            let _receipt = store
                .receive_with(
                    |a| matches!(a, Action::Target(2, Ok(9))),
                    |s| {
                        s.target = Some(Ok(9));
                        s.status = Status::Compared(true);
                    },
                )
                .await
                .unwrap();
            store.finish().await.unwrap();
        });
    }

    #[test]
    fn reports_both_worker_failures() {
        let result = run::<u32, u32>(
            0,
            || Err("no specification".into()),
            || Err("readback failed".into()),
            u32::eq,
        );
        assert_eq!(
            result.unwrap_err(),
            "reference: no specification; target: readback failed"
        );
    }

    #[test]
    fn live_cancellation_drains_external_worker() {
        let drained = Arc::new(AtomicBool::new(false));
        let worker_drained = Arc::clone(&drained);
        let (started, cancel) = oneshot::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let result = drive(run_until_cancelled(
            3,
            || Ok(1u32),
            move || {
                started.send(()).unwrap();
                blocked.recv().unwrap();
                worker_drained.store(true, Ordering::SeqCst);
                Ok(1u32)
            },
            u32::eq,
            async move {
                cancel.await.unwrap();
                // This current-thread host queues cancellation before it can poll
                // the newly released worker's completion effect.
                release.send(()).unwrap();
            },
        ));
        assert!(drained.load(Ordering::SeqCst));
        assert_eq!(result, Err("run cancelled".into()));
    }
}
