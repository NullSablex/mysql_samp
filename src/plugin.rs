use samp::plugin::TickContext;
use samp::prelude::*;

use crate::cache::CacheManager;
use crate::connection::ConnectionManager;
use crate::logger::Logger;
use crate::options::OptionsManager;
use crate::orm::OrmManager;
use crate::password::PasswordManager;
use crate::query::QueryManager;
use crate::stmt::StmtManager;
use crate::transaction::TransactionManager;

pub struct MysqlPlugin {
    pub connections: ConnectionManager,
    pub options: OptionsManager,
    pub cache: CacheManager,
    pub queries: QueryManager,
    pub orm: OrmManager,
    pub passwords: PasswordManager,
    pub stmts: StmtManager,
    pub transactions: TransactionManager,
}

impl MysqlPlugin {
    pub fn new() -> Self {
        Logger::init();

        Self {
            connections: ConnectionManager::new(),
            options: OptionsManager::new(),
            cache: CacheManager::new(),
            queries: QueryManager::new(),
            orm: OrmManager::new(),
            passwords: PasswordManager::new(),
            stmts: StmtManager::new(),
            transactions: TransactionManager::new(),
        }
    }
}

/// See [`SampPlugin::on_load`].
const SLOW_NATIVE: std::time::Duration = std::time::Duration::from_millis(500);

impl SampPlugin for MysqlPlugin {
    fn on_load(&mut self) {
        // Anything that holds the server thread this long is worth a line:
        // the server ran nothing else meanwhile. Expected from MYSQL_SYNC on a
        // slow query; a surprise anywhere else.
        samp::stall::warn_slow_natives(Some(SLOW_NATIVE));
    }

    fn on_unload(&mut self) {
        Logger::info("Plugin unloaded.");
        Logger::flush();
    }

    fn on_amx_load(&mut self, amx: &Amx) {
        let _ = amx;
    }

    fn on_amx_unload(&mut self, amx: &Amx) {
        let ident = amx.ident();

        // Reclaim everything the unloaded script owned. Without this a
        // gamemode restart leaks every handle it ever created.
        self.orm.destroy_by_amx(ident);
        self.options.destroy_by_amx(ident);
        self.stmts.destroy_by_amx(ident);
        self.transactions.destroy_by_amx(ident);
    }

    /// Unified tick: SA-MP's ProcessTick, or open.mp's timer in native mode.
    fn on_tick(&mut self, _ctx: TickContext) {
        // A new frame: whoever made a blocking call last frame has long
        // returned, so its result is nobody's any more.
        //
        // Finished queries and password jobs need nothing here: the worker
        // pools deliver them on the main thread right before this tick.
        self.cache.release_sync_result();
    }

    fn on_omp_ready(&mut self) {
        Logger::info("Open Multiplayer native mode: all components ready.");
    }

    /// Fires when any Open Multiplayer component is being released (not just
    /// ours). We don't query other components, so there's nothing to
    /// invalidate — the log line just helps correlate "mysql_samp misbehaved
    /// after plugin X was unloaded" reports.
    fn on_component_free(&mut self) {
        Logger::info("Open Multiplayer: a neighbouring component is being unloaded.");
    }
}
