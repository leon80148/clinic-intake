use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};

use crate::db::RegisteredPatientMatch;
use crate::his::{HisAdapter, HisHealthCheck, HisMode, HisQueueEntry, HisVisitStats};
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::types::IntakeIdentifyMethod;

/// Zero-HIS standalone adapter: skips registration lookup and HIS history completely.
#[derive(Debug, Default)]
pub struct StandaloneHisAdapter;

#[async_trait]
impl HisAdapter for StandaloneHisAdapter {
    fn mode(&self) -> HisMode {
        HisMode::Standalone
    }

    async fn check_connection(&self) -> HisHealthCheck {
        HisHealthCheck {
            ok: true,
            mode: self.mode().as_str().to_string(),
            detail: "獨立運作模式（未連接外部 HIS，所有問卷直接於內網看板管理）".to_string(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn find_today_registered_matches(
        &self,
        _visit_date: NaiveDate,
        _today_roc: &str,
        _birth_iso: &str,
        _birth_roc: &str,
        _method: &IntakeIdentifyMethod,
        _normalized_identifier: &str,
        _include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        Ok(Vec::new())
    }

    async fn list_today_registered_patients(
        &self,
        _visit_date: NaiveDate,
        _today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        Ok(Vec::new())
    }

    async fn list_today_queue(&self, _visit_date: NaiveDate) -> Result<Vec<HisQueueEntry>, String> {
        Ok(Vec::new())
    }

    async fn get_patient_name(&self, _patient_key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn get_patient_mobile(&self, _patient_key: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn get_patient_history(
        &self,
        _patient_key: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        Ok(None)
    }

    async fn get_recent_visits(
        &self,
        _patient_key: &str,
        _before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        Ok(Vec::new())
    }

    async fn find_visit_ended_at(
        &self,
        _visit_date: NaiveDate,
        _patient_key: &str,
    ) -> Result<Option<DateTime<Utc>>, String> {
        Ok(None)
    }

    async fn get_visit_stats(
        &self,
        _from_date: NaiveDate,
        _to_date: NaiveDate,
        _intake_keys: &HashSet<(NaiveDate, String)>,
    ) -> Result<Option<HisVisitStats>, String> {
        Ok(None)
    }
}
