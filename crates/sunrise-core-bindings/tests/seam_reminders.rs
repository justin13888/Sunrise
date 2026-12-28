//! The briefs and the daily glance, against a real vault through the seam.

use sunrise_core_bindings::CoreCommand;

mod support;
use support::{draft, open_core};

#[tokio::test(flavor = "multi_thread")]
async fn the_briefs_and_the_glance_answer_in_the_readers_zone() {
    let (_dir, core) = open_core().await;
    let id = core
        .submit(CoreCommand::CreateTask {
            draft: draft("Ship the thing"),
        })
        .await
        .unwrap()
        .entity;
    core.submit(CoreCommand::CompleteTask { id }).await.unwrap();
    let now = core.now_ms();

    let morning = core.morning_brief(now).await.unwrap();
    let ids: Vec<_> = morning.sections.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, ["yesterday", "today", "triage", "due"]);
    assert_eq!(
        morning.sections[1].tasks.len(),
        1,
        "finished today, not yesterday"
    );
    assert!(morning.headline.starts_with("1 completed since yesterday"));

    let evening = core.evening_brief(now).await.unwrap();
    assert_eq!(evening.sections.len(), 3);

    let glance = core.daily_review(now).await.unwrap();
    // Yesterday's midnight: at least a (23-hour, on a DST day) day back.
    assert!(now - glance.window.start_ms >= 23 * 3_600_000, "{glance:?}");
    assert!(now - glance.window.start_ms <= 49 * 3_600_000, "{glance:?}");

    let name = core.export_filename(
        sunrise_domain::ExportDataset::Trends,
        sunrise_domain::ExportFormat::Csv,
        now,
    );
    assert!(name.starts_with("sunrise-trends-"), "{name}");
    assert_eq!(std::path::Path::new(&name).extension().unwrap(), "csv");
    core.shutdown().await;
}
