//! Persistent player balances and transfers.

use mod_api::{ConfigFileError, ConfigPath, ServerHost};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

const ECONOMY_FILE: &str = "economy.json";
const DEFAULT_START_BALANCE: i64 = 1000;
const MAX_AMOUNT: i64 = 1_000_000_000_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EconomyFile {
    #[serde(default = "default_version")]
    version: u32,
    #[serde(default = "default_start")]
    start_balance: i64,
    #[serde(default)]
    balances: BTreeMap<String, i64>,
}

fn default_version() -> u32 {
    1
}

fn default_start() -> i64 {
    DEFAULT_START_BALANCE
}

impl Default for EconomyFile {
    fn default() -> Self {
        Self {
            version: 1,
            start_balance: DEFAULT_START_BALANCE,
            balances: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct EconomyState {
    data: Option<EconomyFile>,
    load_error: Option<String>,
}

fn lock(state: &Mutex<EconomyState>) -> std::sync::MutexGuard<'_, EconomyState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn normalize_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn load_balance(host: &mut dyn ServerHost) -> Result<EconomyFile, String> {
    let path = ConfigPath::new(ECONOMY_FILE).map_err(|error| error.to_string())?;
    match host.world_data_files().read(&path) {
        Ok(bytes) => {
            let mut file: EconomyFile = serde_json::from_slice(&bytes)
                .map_err(|error| format!("经济数据格式错误: {error}"))?;
            if file.version == 0 {
                file.version = 1;
            }
            if file.version != 1 {
                return Err(format!("不支持的经济数据版本: {}", file.version));
            }
            if file.start_balance < 0 {
                return Err("经济初始余额不能为负数".to_string());
            }
            Ok(file)
        }
        Err(ConfigFileError::NotFound) => Ok(EconomyFile::default()),
        Err(error) => Err(format!("读取经济数据失败: {error}")),
    }
}

fn save_balance(host: &mut dyn ServerHost, file: &EconomyFile) -> Result<(), String> {
    let path = ConfigPath::new(ECONOMY_FILE).map_err(|error| error.to_string())?;
    let bytes = serde_json::to_vec_pretty(file).map_err(|error| error.to_string())?;
    host.world_data_files()
        .write(&path, &bytes)
        .map_err(|error| format!("保存经济数据失败: {error}"))
}

fn ensure_loaded(state: &mut EconomyState, host: &mut dyn ServerHost) -> Result<(), String> {
    if let Some(error) = &state.load_error {
        return Err(error.clone());
    }
    if state.data.is_none() {
        match load_balance(host) {
            Ok(file) => state.data = Some(file),
            Err(error) => {
                log::error!("economy: {error}");
                state.load_error = Some(error.clone());
                return Err(error);
            }
        }
    }
    Ok(())
}

fn checked_amount(amount: i64) -> Result<i64, String> {
    if amount <= 0 {
        return Err("金额必须大于 0".to_string());
    }
    if amount > MAX_AMOUNT {
        return Err(format!("单次金额不能超过 {MAX_AMOUNT}"));
    }
    Ok(amount)
}

fn checked_add(a: i64, b: i64) -> Result<i64, String> {
    if a < 0 || b < 0 {
        return Err("余额不能为负数".to_string());
    }
    a.checked_add(b)
        .filter(|value| *value <= MAX_AMOUNT)
        .ok_or_else(|| "余额超过上限".to_string())
}

/// Create the starting balance for a player when they first authenticate.
pub fn ensure_player(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<i64, String> {
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let key = normalize_name(name);
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    let amount = if let Some(amount) = next.balances.get(&key) {
        *amount
    } else {
        let amount = next.start_balance;
        next.balances.insert(key.clone(), amount);
        save_balance(host, &next)?;
        state.data = Some(next);
        amount
    };
    Ok(amount)
}

pub fn balance_of(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    name: &str,
) -> Result<i64, String> {
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(file) = &state.data else {
        return Err("经济数据不可用".to_string());
    };
    Ok(file
        .balances
        .get(&normalize_name(name))
        .copied()
        .unwrap_or(file.start_balance))
}

pub fn set_balance(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    name: &str,
    amount: i64,
) -> Result<i64, String> {
    if amount < 0 {
        return Err("余额不能为负数".to_string());
    }
    if amount > MAX_AMOUNT {
        return Err("余额超过上限".to_string());
    }
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    next.balances.insert(normalize_name(name), amount);
    save_balance(host, &next)?;
    state.data = Some(next);
    Ok(amount)
}

pub fn add_balance(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    name: &str,
    amount: i64,
) -> Result<i64, String> {
    let amount = checked_amount(amount)?;
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    let key = normalize_name(name);
    let current = next
        .balances
        .get(&key)
        .copied()
        .unwrap_or(next.start_balance);
    let new_value = checked_add(current, amount)?;
    next.balances.insert(key, new_value);
    save_balance(host, &next)?;
    state.data = Some(next);
    Ok(new_value)
}

pub fn take_balance(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    name: &str,
    amount: i64,
) -> Result<i64, String> {
    let amount = checked_amount(amount)?;
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    let key = normalize_name(name);
    let current = next
        .balances
        .get(&key)
        .copied()
        .unwrap_or(next.start_balance);
    if current < amount {
        return Err("余额不足".to_string());
    }
    let new_value = current - amount;
    next.balances.insert(key, new_value);
    save_balance(host, &next)?;
    state.data = Some(next);
    Ok(new_value)
}

pub fn transfer(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    from: &str,
    to: &str,
    amount: i64,
) -> Result<(i64, i64), String> {
    let amount = checked_amount(amount)?;
    if normalize_name(from) == normalize_name(to) {
        return Err("不能给自己转账".to_string());
    }
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    let from_key = normalize_name(from);
    let to_key = normalize_name(to);
    let from_balance = next
        .balances
        .get(&from_key)
        .copied()
        .unwrap_or(next.start_balance);
    if from_balance < amount {
        return Err("余额不足".to_string());
    }
    let to_balance = next
        .balances
        .get(&to_key)
        .copied()
        .unwrap_or(next.start_balance);
    let new_to = checked_add(to_balance, amount)?;
    let new_from = from_balance - amount;
    next.balances.insert(from_key, new_from);
    next.balances.insert(to_key, new_to);
    save_balance(host, &next)?;
    state.data = Some(next);
    Ok((new_from, new_to))
}

pub fn set_start_balance(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    amount: i64,
) -> Result<i64, String> {
    if amount < 0 || amount > MAX_AMOUNT {
        return Err("初始余额超出允许范围".to_string());
    }
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(mut next) = state.data.clone() else {
        return Err("经济数据不可用".to_string());
    };
    next.start_balance = amount;
    save_balance(host, &next)?;
    state.data = Some(next);
    Ok(amount)
}

/// Snapshot used by the sidebar updater; never holds the lock while calling
/// into the host.
pub fn snapshot(state: &Mutex<EconomyState>, host: &mut dyn ServerHost) -> BTreeMap<String, i64> {
    let mut state = lock(state);
    if ensure_loaded(&mut state, host).is_err() {
        return BTreeMap::new();
    }
    state
        .data
        .as_ref()
        .map(|file| file.balances.clone())
        .unwrap_or_default()
}

pub fn start_balance(state: &Mutex<EconomyState>, host: &mut dyn ServerHost) -> i64 {
    let mut state = lock(state);
    if ensure_loaded(&mut state, host).is_err() {
        return DEFAULT_START_BALANCE;
    }
    state
        .data
        .as_ref()
        .map_or(DEFAULT_START_BALANCE, |file| file.start_balance)
}

pub fn top(
    state: &Mutex<EconomyState>,
    host: &mut dyn ServerHost,
    limit: usize,
) -> Result<Vec<(String, i64)>, String> {
    let mut state = lock(state);
    ensure_loaded(&mut state, host)?;
    let Some(file) = &state.data else {
        return Err("经济数据不可用".to_string());
    };
    let mut values: Vec<(String, i64)> = file
        .balances
        .iter()
        .map(|(name, amount)| (name.clone(), *amount))
        .collect();
    values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    values.truncate(limit);
    Ok(values)
}

/// Resolve a displayed balance; a player who has not earned a record yet gets
/// the configured starting balance.
pub fn display_balance(balances: &BTreeMap<String, i64>, start: i64, name: &str) -> i64 {
    balances
        .get(&normalize_name(name))
        .copied()
        .unwrap_or(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_checks() {
        assert!(checked_amount(0).is_err());
        assert!(checked_amount(-1).is_err());
        assert_eq!(checked_amount(10).unwrap(), 10);
        assert!(checked_add(MAX_AMOUNT, 1).is_err());
    }

    #[test]
    fn display_balance_falls_back_to_start() {
        let balances = BTreeMap::new();
        assert_eq!(display_balance(&balances, 1000, "Steve"), 1000);
    }
}
