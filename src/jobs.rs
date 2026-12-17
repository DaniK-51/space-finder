//! Фоновые задачи интерфейса: загрузка снимков из индекса и построение
//! отфильтрованного/отсортированного списка файлов. Тяжёлая работа никогда
//! не выполняется в UI-потоке — окно всегда отзывчиво.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use crate::index::Index;
use crate::model::{build_view, Prepared, ScanResult, ViewSpec};

/// Задание для фонового потока.
pub enum Job {
    /// Загрузить снимок из индекса.
    LoadScan { id: i64 },
    /// Построить список файлов по фильтрам. `seq` — номер запроса (защита от гонок).
    BuildView {
        result: Arc<ScanResult>,
        spec: ViewSpec,
        seq: u64,
    },
}

/// Событие от фонового потока.
pub enum JobEvent {
    Loaded(Box<Prepared>),
    LoadFailed(String),
    ViewDone { seq: u64, view: Vec<u32> },
}

/// Ручка на пул фоновых задач.
pub struct Jobs {
    pub tx: Sender<Job>,
    pub rx: Receiver<JobEvent>,
    /// Прогресс текущей фоновой операции (прочитано/сохранено строк).
    pub progress: Arc<AtomicU64>,
}

/// Запускает единственный рабочий поток задач.
pub fn start() -> Jobs {
    let (tx, job_rx) = channel::<Job>();
    let (event_tx, rx) = channel::<JobEvent>();
    let progress = Arc::new(AtomicU64::new(0));
    let p = progress.clone();

    let _ = std::thread::Builder::new()
        .name("jobs".into())
        .spawn(move || {
            while let Ok(job) = job_rx.recv() {
                match job {
                    Job::LoadScan { id } => {
                        p.store(0, Relaxed);
                        let outcome = Index::open_default()
                            .and_then(|index| index.load_scan(id, Some(&p)));
                        match outcome {
                            Ok(result) => {
                                let prepared = Prepared::from_result(result);
                                let _ = event_tx.send(JobEvent::Loaded(Box::new(prepared)));
                            }
                            Err(e) => {
                                let _ = event_tx.send(JobEvent::LoadFailed(e));
                            }
                        }
                    }
                    Job::BuildView { result, spec, seq } => {
                        let view = build_view(&result, &spec);
                        let _ = event_tx.send(JobEvent::ViewDone { seq, view });
                    }
                }
            }
        });

    Jobs { tx, rx, progress }
}
