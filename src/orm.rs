use samp::amx::{AmxIdent, GlobalVar};
use samp::handles::HandleMap;

use crate::connection::{EscapeMode, escape_identifier, escape_string};

// The upper bound on the buffer `orm_addvar_string` accepts - what protects
// the AMX heap from an oversized write through a hostile `max_len` - lives in
// `crate::limits` now, so a script can raise it: MYSQL_LIMIT_ORM_STRING_LEN.

/// ORM error codes exposed to Pawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum OrmError {
    Ok = 0,
    NoData = 1,
}

/// A bound Pawn variable mapped to a database column.
///
/// The variable is read when a query is built and written when a cache is
/// applied, long after the native that bound it returned, so it is held as a
/// [`GlobalVar`]: the script is looked up and the range re-checked on every
/// access. A script that was unloaded meanwhile reads as empty and is not
/// written, and no `max_len` can reach past the script's data.
#[derive(Debug, Clone)]
pub enum OrmVarBinding {
    Int {
        var: GlobalVar,
        column: String,
    },
    Float {
        var: GlobalVar,
        column: String,
    },
    /// `var` spans the whole buffer, `max_len` cells.
    String {
        var: GlobalVar,
        column: String,
    },
}

impl OrmVarBinding {
    pub fn column_name(&self) -> &str {
        match self {
            OrmVarBinding::Int { column, .. } => column,
            OrmVarBinding::Float { column, .. } => column,
            OrmVarBinding::String { column, .. } => column,
        }
    }
}

/// A single ORM instance mapping a Pawn struct to a database table.
pub struct OrmInstance {
    pub table: String,
    pub conn_id: i32,
    pub key_column: Option<String>,
    pub variables: Vec<OrmVarBinding>,
    pub errno: OrmError,
    pub amx_ident: AmxIdent,
}

impl OrmInstance {
    pub fn new(table: String, conn_id: i32, amx_ident: AmxIdent) -> Self {
        Self {
            table,
            conn_id,
            key_column: None,
            variables: Vec::new(),
            errno: OrmError::Ok,
            amx_ident,
        }
    }

    /// Reads a string binding: its bytes up to the terminator, as UTF-8.
    ///
    /// UTF-8 is what the connection uses (`SET NAMES utf8mb4`). Mapping each
    /// byte to a `char` instead would treat the input as Latin-1 and re-encode
    /// it, turning the two bytes of "é" into four ("Ã©").
    fn read_string(var: &GlobalVar) -> String {
        var.with(|cells| {
            let bytes: Vec<u8> = cells
                .iter()
                .take_while(|&&cell| cell != 0)
                // Character cells hold 0..=255; anything wider keeps its low
                // byte, as the AMX itself does.
                .map(|&cell| u8::try_from(cell & 0xFF).unwrap_or(0))
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        })
        .unwrap_or_default()
    }

    /// Writes `value` into a string binding, cut on a whole character to fit
    /// with its terminator.
    fn write_string(var: &GlobalVar, value: &str) {
        let _ = var.with(|cells| cells.write_str_truncated(value));
    }

    /// `Some` while the script that created the instance is loaded.
    fn script_loaded(&self) -> Option<()> {
        samp::amx::get(self.amx_ident).map(|_| ())
    }

    /// Reads a variable value as an SQL-safe string.
    fn read_var_as_sql(&self, var: &OrmVarBinding, mode: EscapeMode) -> String {
        match var {
            OrmVarBinding::Int { var, .. } => format!("{}", var.read_int().unwrap_or(0)),
            OrmVarBinding::Float { var, .. } => format!("{}", var.read_float().unwrap_or(0.0)),
            OrmVarBinding::String { var, .. } => {
                format!("'{}'", escape_string(&Self::read_string(var), mode))
            }
        }
    }

    /// Reads the key column's current value from AMX memory.
    fn read_key_value(&self, mode: EscapeMode) -> Option<String> {
        let key_col = self.key_column.as_ref()?;
        let var = self.variables.iter().find(|v| v.column_name() == key_col)?;
        Some(self.read_var_as_sql(var, mode))
    }

    /// Builds a SELECT query for this ORM instance.
    pub fn build_select(&self, mode: EscapeMode) -> Option<String> {
        let key = self.key_column.as_ref()?;
        self.script_loaded()?;

        let columns: Vec<String> = self
            .variables
            .iter()
            .map(|v| format!("`{}`", escape_identifier(v.column_name())))
            .collect();

        if columns.is_empty() {
            return None;
        }

        let key_value = self.read_key_value(mode)?;

        Some(format!(
            "SELECT {} FROM `{}` WHERE `{}` = {}",
            columns.join(", "),
            escape_identifier(&self.table),
            escape_identifier(key),
            key_value
        ))
    }

    /// Builds an INSERT query for this ORM instance.
    pub fn build_insert(&self, mode: EscapeMode) -> Option<String> {
        self.script_loaded()?;

        if self.variables.is_empty() {
            return None;
        }

        let mut cols = Vec::new();
        let mut vals = Vec::new();

        for var in &self.variables {
            cols.push(format!("`{}`", escape_identifier(var.column_name())));
            vals.push(self.read_var_as_sql(var, mode));
        }

        Some(format!(
            "INSERT INTO `{}` ({}) VALUES ({})",
            escape_identifier(&self.table),
            cols.join(", "),
            vals.join(", ")
        ))
    }

    /// Builds an UPDATE query for this ORM instance.
    pub fn build_update(&self, mode: EscapeMode) -> Option<String> {
        let key = self.key_column.as_ref()?;
        self.script_loaded()?;

        if self.variables.is_empty() {
            return None;
        }

        let mut sets = Vec::new();
        for var in &self.variables {
            sets.push(format!(
                "`{}` = {}",
                escape_identifier(var.column_name()),
                self.read_var_as_sql(var, mode)
            ));
        }

        let key_value = self.read_key_value(mode)?;

        Some(format!(
            "UPDATE `{}` SET {} WHERE `{}` = {}",
            escape_identifier(&self.table),
            sets.join(", "),
            escape_identifier(key),
            key_value
        ))
    }

    /// Builds a DELETE query for this ORM instance.
    pub fn build_delete(&self, mode: EscapeMode) -> Option<String> {
        let key = self.key_column.as_ref()?;
        self.script_loaded()?;
        let key_value = self.read_key_value(mode)?;

        Some(format!(
            "DELETE FROM `{}` WHERE `{}` = {}",
            escape_identifier(&self.table),
            escape_identifier(key),
            key_value
        ))
    }

    /// Checks if the key value is zero/empty (used by orm_save to decide INSERT vs UPDATE).
    pub fn is_key_empty(&self) -> bool {
        if self.script_loaded().is_none() {
            return true;
        }

        let key_col = match &self.key_column {
            Some(k) => k,
            None => return true,
        };

        let var = match self.variables.iter().find(|v| v.column_name() == key_col) {
            Some(v) => v,
            None => return true,
        };

        match var {
            OrmVarBinding::Int { var, .. } => var.read_int().unwrap_or(0) == 0,
            OrmVarBinding::Float { var, .. } => var.read_float().unwrap_or(0.0) == 0.0,
            OrmVarBinding::String { var, .. } => Self::read_string(var).is_empty(),
        }
    }

    /// Writes cache values into the bound Pawn variables.
    pub fn apply_cache(&self, cache: &crate::cache::CacheEntry, row: usize) {
        for var in &self.variables {
            let col_idx = match cache.field_index(var.column_name()) {
                Some(i) => i,
                None => continue,
            };

            let value = match cache.get_value(row, col_idx) {
                Some(Some(v)) => v,
                _ => continue,
            };

            match var {
                OrmVarBinding::Int { var, .. } => {
                    let _ = var.write_int(value.parse::<i32>().unwrap_or(0));
                }
                OrmVarBinding::Float { var, .. } => {
                    let _ = var.write_float(value.parse::<f32>().unwrap_or(0.0));
                }
                OrmVarBinding::String { var, .. } => Self::write_string(var, value),
            }
        }
    }
}

/// Manages all ORM instances.
pub struct OrmManager {
    instances: HandleMap<OrmInstance>,
}

impl OrmManager {
    pub fn new() -> Self {
        Self {
            instances: HandleMap::new(),
        }
    }

    /// Creates a new ORM instance. Returns the ORM ID (>= 1).
    pub fn create(&mut self, table: String, conn_id: i32, amx_ident: AmxIdent) -> i32 {
        self.instances
            .insert_for(amx_ident, OrmInstance::new(table, conn_id, amx_ident))
            .unwrap_or(0)
    }

    /// Destroys an ORM instance.
    pub fn destroy(&mut self, id: i32) -> bool {
        self.instances.remove(id).is_some()
    }

    /// Returns a reference to an ORM instance.
    pub fn get(&self, id: i32) -> Option<&OrmInstance> {
        self.instances.get(id)
    }

    /// Returns a mutable reference to an ORM instance.
    pub fn get_mut(&mut self, id: i32) -> Option<&mut OrmInstance> {
        self.instances.get_mut(id)
    }

    /// Destroys all ORM instances associated with a given AMX.
    pub fn destroy_by_amx(&mut self, ident: AmxIdent) {
        self.instances.remove_owned_by(ident);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_ident() -> AmxIdent {
        AmxIdent::from(std::ptr::dangling_mut::<samp::raw::types::AMX>())
    }

    fn dummy_ident_2() -> AmxIdent {
        AmxIdent::from(2usize as *mut samp::raw::types::AMX)
    }

    // OrmError tests

    #[test]
    fn orm_error_values() {
        assert_eq!(OrmError::Ok as i32, 0);
        assert_eq!(OrmError::NoData as i32, 1);
    }

    // OrmManager tests

    #[test]
    fn manager_create_incremental_ids() {
        let mut mgr = OrmManager::new();
        let id1 = mgr.create("users".to_string(), 1, dummy_ident());
        let id2 = mgr.create("vehicles".to_string(), 1, dummy_ident());
        assert_eq!(id1, 1);
        assert_eq!(id2, 2);
    }

    #[test]
    fn manager_get() {
        let mut mgr = OrmManager::new();
        let id = mgr.create("users".to_string(), 1, dummy_ident());
        let instance = mgr.get(id).unwrap();
        assert_eq!(instance.table, "users");
        assert_eq!(instance.conn_id, 1);
    }

    #[test]
    fn manager_get_nonexistent() {
        let mgr = OrmManager::new();
        assert!(mgr.get(999).is_none());
    }

    #[test]
    fn manager_get_mut() {
        let mut mgr = OrmManager::new();
        let id = mgr.create("users".to_string(), 1, dummy_ident());
        let instance = mgr.get_mut(id).unwrap();
        instance.key_column = Some("id".to_string());

        assert_eq!(mgr.get(id).unwrap().key_column.as_deref(), Some("id"));
    }

    #[test]
    fn manager_destroy() {
        let mut mgr = OrmManager::new();
        let id = mgr.create("users".to_string(), 1, dummy_ident());
        assert!(mgr.destroy(id));
        assert!(mgr.get(id).is_none());
    }

    #[test]
    fn manager_destroy_nonexistent() {
        let mut mgr = OrmManager::new();
        assert!(!mgr.destroy(999));
    }

    #[test]
    fn manager_destroy_by_amx() {
        let mut mgr = OrmManager::new();
        let id1 = mgr.create("users".to_string(), 1, dummy_ident());
        let id2 = mgr.create("vehicles".to_string(), 1, dummy_ident_2());
        let id3 = mgr.create("houses".to_string(), 1, dummy_ident());

        mgr.destroy_by_amx(dummy_ident());

        assert!(mgr.get(id1).is_none()); // destroyed
        assert!(mgr.get(id2).is_some()); // kept (different AMX)
        assert!(mgr.get(id3).is_none()); // destroyed
    }

    #[test]
    fn orm_instance_defaults() {
        let inst = OrmInstance::new("players".to_string(), 1, dummy_ident());
        assert_eq!(inst.table, "players");
        assert_eq!(inst.conn_id, 1);
        assert!(inst.key_column.is_none());
        assert!(inst.variables.is_empty());
        assert_eq!(inst.errno, OrmError::Ok);
    }
}
