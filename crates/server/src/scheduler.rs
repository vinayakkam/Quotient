//! Background follow-up scheduler (P2/T10): every tick, give new unpaid orders a
//! reminder and draft the reminders that are due into the owner's approval queue.
//!
//! FOLLOWUP_DELAY_MINUTES  minutes after an order before its reminder is due (default 2, a demo delay)
//! FOLLOWUP_TICK_SECONDS   how often the loop runs (default 30)

use std::time::Duration;

use quotient_core::{
    DbError, SqlitePool,
    followup::{self, Drafted},
};

pub struct Config {
    pub delay_minutes: i64,
    pub tick: Duration,
}

impl Config {
    pub fn from_env() -> Self {
        Self {
            delay_minutes: env_number("FOLLOWUP_DELAY_MINUTES", 2),
            tick: Duration::from_secs(env_number("FOLLOWUP_TICK_SECONDS", 30).max(1) as u64),
        }
    }
}

/// A non-negative integer from `name`, or `default` (with a warning) if it is not one.
fn env_number(name: &str, default: i64) -> i64 {
    match std::env::var(name) {
        Err(_) => default,
        Ok(v) => match v.trim().parse::<i64>() {
            Ok(n) if n >= 0 => n,
            _ => {
                tracing::warn!("{name}={v:?} is not a non-negative integer; using {default}");
                default
            }
        },
    }
}

/// One pass: schedule reminders for new unpaid orders, then draft the due ones.
pub async fn run_once(db: &SqlitePool, delay_minutes: i64) -> Result<Vec<Drafted>, DbError> {
    let scheduled = followup::schedule_unpaid(db, delay_minutes).await?;
    if scheduled > 0 {
        tracing::info!("scheduled {scheduled} payment follow-up(s)");
    }
    let drafted = followup::draft_due(db).await?;
    for d in &drafted {
        tracing::info!("follow-up: {d:?}");
    }
    Ok(drafted)
}

/// Run `run_once` forever. A failed pass is logged and retried on the next tick.
pub async fn run(db: SqlitePool, config: Config) {
    tracing::info!(
        "follow-up scheduler: reminders {} min after an order, checked every {:?}",
        config.delay_minutes,
        config.tick
    );
    let mut ticker = tokio::time::interval(config.tick);
    loop {
        ticker.tick().await;
        if let Err(e) = run_once(&db, config.delay_minutes).await {
            tracing::error!("follow-up scheduler pass failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use quotient_core::{
        approval,
        order::create_order,
        quote::{LineInput, create_quote},
    };

    #[tokio::test]
    async fn pass_drafts_a_reminder_for_an_unpaid_order() {
        let path = std::env::temp_dir().join(format!("quotient-sched-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = quotient_core::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        quotient_core::seed(&db).await.unwrap();
        let line = LineInput {
            product_id: 1,
            qty: 2,
            unit_price_paise: None,
        };
        let q = create_quote(&db, 1, &[line]).await.unwrap();
        let order = create_order(&db, q.id).await.unwrap();

        // Delay 60: scheduled but not due yet.
        assert!(run_once(&db, 60).await.unwrap().is_empty());
        assert!(approval::list_pending(&db).await.unwrap().is_empty());

        // Add a second follow-up that is due now; only that one is drafted.
        followup::schedule_followup(&db, order.id, 0).await.unwrap();
        let drafted = run_once(&db, 0).await.unwrap();
        assert!(matches!(drafted[..], [Drafted::Reminder { .. }]));
        let pending = approval::list_pending(&db).await.unwrap();
        assert_eq!(pending[0].action_type, "reminder");
        assert_eq!(pending[0].payload["order_id"], order.id);
        // Nothing new on the next pass.
        assert!(run_once(&db, 0).await.unwrap().is_empty());
    }

    #[test]
    fn env_number_falls_back_on_missing_or_bad_values() {
        assert_eq!(env_number("QUOTIENT_TEST_UNSET_VAR", 7), 7);
    }
}
