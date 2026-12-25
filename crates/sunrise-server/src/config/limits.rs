//! The `[limits]` table.
//!
//! `docs/06-server/api.md` §Rate limits is the policy these numbers implement:
//! one row per route group, and the per-device and per-account budgets the
//! handlers charge after authentication. Every default here is that table's
//! default, so a self-hoster who writes no `[limits]` table runs the documented
//! policy.

use serde::{Deserialize, Serialize};

/// Every rate limit the relay enforces.
///
/// Per-address rows are per minute, the unit the policy table is written in.
/// The weighted budgets are in the unit their cost is counted in: ops, or
/// bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LimitsConfig {
    /// `false` turns every limit off. For a benchmark or a load test, never a
    /// public relay.
    pub enabled: bool,
    /// `GET /api/v1/health` and `GET /metrics`, per client address.
    pub probe_per_min: u32,
    /// `GET /api/v1/meta`, per client address.
    pub meta_per_min: u32,
    /// `POST /api/v1/accounts` and `POST /api/v1/devices`, per client address.
    pub bootstrap_per_min: u32,
    /// The account and device management routes, per client address.
    pub account_per_min: u32,
    /// The blob routes, per client address. A transfer is one request per
    /// chunk, so this has to stay above what the byte budgets below allow, or
    /// it and not they would be the limit.
    pub blob_per_min: u32,
    /// The five sync routes, per client address: a backstop, sized for an
    /// office or a carrier NAT behind one address. What bounds one client is
    /// `sync_requests_per_min`; the default is ten devices' worth of it.
    pub sync_per_min: u32,
    /// The four pairing routes, per client address.
    pub pairing_per_min: u32,
    /// `401`s per client address per five minutes. Past it, a request to an
    /// authenticated route is refused before its bearer is verified.
    pub failed_auth_per_5min: u32,
    /// Requests per device per minute across the five sync routes, or per
    /// account where the caller signed with no device. The default is twice the
    /// ten commits a second the propagation budget is measured at, each its own
    /// `POST`, so a device in a bulk edit has room for its cursors and retries.
    pub sync_requests_per_min: u32,
    /// Ops per device per second on `POST /api/v1/sync/ops`, bursting to ten
    /// seconds' worth.
    pub ops_per_sec: u32,
    /// Chunk bytes per device per minute on `PUT /api/v1/blobs/{..}/{..}`.
    pub blob_upload_bytes_per_min: u64,
    /// Blob bytes per device per minute on the two blob reads.
    pub blob_download_bytes_per_min: u64,
    /// Uploads one account may have open at once, between `init` and
    /// `finalize`.
    pub open_uploads: u32,
    /// New sync sessions per device per five minutes.
    pub sessions_per_5min: u32,
    /// Event streams one device may hold open at once.
    pub streams: u32,
    /// Pairing sessions one account may open in a rolling hour, and separately
    /// how many typed codes it may look up.
    pub pair_attempts_per_hour: u32,
    /// The same, in a rolling day.
    pub pair_attempts_per_day: u32,
    /// The same per client address, in a rolling hour.
    pub pair_attempts_per_address_per_hour: u32,
}

/// The default `sync_requests_per_min`.
const SYNC_REQUESTS_PER_MIN: u32 = 1_200;

/// How many devices behind one address may each spend their whole sync budget
/// before the default address backstop refuses any of them.
///
/// The backstop is not what keeps a stranger out: a request whose credential
/// is refused spends `failed_auth_per_5min`, and past that is turned away
/// before the bearer is verified. It bounds how much one address may ask with
/// good credentials, which at ten devices is 200 requests a second.
const DEVICES_PER_ADDRESS: u32 = 10;

/// The default `blob_upload_bytes_per_min`.
const BLOB_UPLOAD_BYTES_PER_MIN: u64 = 64 * 1024 * 1024;

/// The default `blob_download_bytes_per_min`.
const BLOB_DOWNLOAD_BYTES_PER_MIN: u64 = 256 * 1024 * 1024;

/// The default `blob_per_min`: two devices behind one address, each spending
/// both byte budgets in the 256 KiB chunks a client seals, with a tenth over
/// for the requests around the chunks.
const BLOB_PER_MIN: u32 = 2_816;

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            probe_per_min: 120,
            meta_per_min: 60,
            bootstrap_per_min: 10,
            account_per_min: 60,
            blob_per_min: BLOB_PER_MIN,
            sync_per_min: DEVICES_PER_ADDRESS * SYNC_REQUESTS_PER_MIN,
            pairing_per_min: 600,
            failed_auth_per_5min: 20,
            sync_requests_per_min: SYNC_REQUESTS_PER_MIN,
            ops_per_sec: 50,
            blob_upload_bytes_per_min: BLOB_UPLOAD_BYTES_PER_MIN,
            blob_download_bytes_per_min: BLOB_DOWNLOAD_BYTES_PER_MIN,
            open_uploads: 16,
            sessions_per_5min: 10,
            streams: 4,
            pair_attempts_per_hour: sunrise_pairing::RATE_LIMIT_HOURLY,
            pair_attempts_per_day: sunrise_pairing::RATE_LIMIT_DAILY,
            pair_attempts_per_address_per_hour: sunrise_pairing::RATE_LIMIT_PER_ADDRESS_HOURLY,
        }
    }
}

impl LimitsConfig {
    /// Every limit off, for tests that exercise something else at volume.
    #[must_use]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }

    /// The first limit set to zero, by its key name.
    ///
    /// Zero would refuse every request it covers, which is a relay that boots
    /// and serves nothing; `enabled = false` is how a limit is turned off.
    #[must_use]
    pub fn first_zero(&self) -> Option<&'static str> {
        let rows: [(&'static str, u64); 18] = [
            ("probe_per_min", self.probe_per_min.into()),
            ("meta_per_min", self.meta_per_min.into()),
            ("bootstrap_per_min", self.bootstrap_per_min.into()),
            ("account_per_min", self.account_per_min.into()),
            ("blob_per_min", self.blob_per_min.into()),
            ("sync_per_min", self.sync_per_min.into()),
            ("pairing_per_min", self.pairing_per_min.into()),
            ("sync_requests_per_min", self.sync_requests_per_min.into()),
            ("failed_auth_per_5min", self.failed_auth_per_5min.into()),
            ("ops_per_sec", self.ops_per_sec.into()),
            ("blob_upload_bytes_per_min", self.blob_upload_bytes_per_min),
            (
                "blob_download_bytes_per_min",
                self.blob_download_bytes_per_min,
            ),
            ("open_uploads", self.open_uploads.into()),
            ("sessions_per_5min", self.sessions_per_5min.into()),
            ("streams", self.streams.into()),
            ("pair_attempts_per_hour", self.pair_attempts_per_hour.into()),
            ("pair_attempts_per_day", self.pair_attempts_per_day.into()),
            (
                "pair_attempts_per_address_per_hour",
                self.pair_attempts_per_address_per_hour.into(),
            ),
        ];
        rows.into_iter().find(|(_, v)| *v == 0).map(|(k, _)| k)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_carry_no_zero() {
        assert_eq!(LimitsConfig::default().first_zero(), None);
    }

    /// **The address backstop holds the devices the docs say it does**, each
    /// spending its whole budget, and both pages state the shipped numbers.
    #[test]
    fn the_sync_backstop_holds_ten_whole_devices_and_the_docs_say_so() {
        let limits = LimitsConfig::default();
        assert_eq!(limits.sync_per_min, 10 * limits.sync_requests_per_min);

        let api = include_str!("../../../../docs/06-server/api.md");
        assert!(api.contains("its address bucket holds ten devices"));
        let thousands = |n: u32| format!("{},{:03}", n / 1_000, n % 1_000);
        for (key, value) in [
            ("sync_per_min", limits.sync_per_min),
            ("sync_requests_per_min", limits.sync_requests_per_min),
        ] {
            let row = format!("{} / min", thousands(value));
            assert!(
                api.lines()
                    .any(|l| l.contains(&row) && l.contains(&format!("(`{key}`)"))),
                "api.md §Rate limits does not give {key} as {row}"
            );
            let guide = include_str!("../../../../docs/06-server/self-hosting.md");
            let line = guide
                .lines()
                .find(|l| l.split_whitespace().next() == Some(key))
                .unwrap_or_else(|| panic!("self-hosting.md lists no {key}"));
            assert_eq!(
                line.split_whitespace().nth(2),
                Some(value.to_string().as_str()),
                "{line}"
            );
        }
    }

    #[test]
    fn a_zero_is_named_by_its_key() {
        let limits = LimitsConfig {
            streams: 0,
            ..LimitsConfig::default()
        };
        assert_eq!(limits.first_zero(), Some("streams"));
    }
}
