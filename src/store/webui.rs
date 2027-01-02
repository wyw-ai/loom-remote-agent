use super::*;

impl Store {
    pub(crate) fn save_webui_login(
        &self,
        previous: Option<&str>,
        id: &str,
        binding: &[u8],
        ttl: i64,
    ) -> Result<()> {
        self.tx(|c| {
            c.execute(
                "DELETE FROM webui_logins WHERE id=? OR expires<=unixepoch()",
                [previous],
            )?;
            c.execute(
                "INSERT INTO webui_logins(id,binding,expires) VALUES(?,?,unixepoch()+?)",
                params![id, binding, ttl],
            )?;
            Ok(())
        })
    }

    pub(crate) fn webui_binding(&self, id: &str) -> Result<Option<Vec<u8>>> {
        self.read(|c| {
            Ok(c.query_row(
                "SELECT binding FROM webui_logins WHERE id=? AND expires>unixepoch()",
                [id],
                |row| row.get(0),
            )
            .optional()?)
        })
    }

    // Only one callback may redeem a pending login, even across API replicas.
    pub(crate) fn consume_loom_login(&self, id: &str) -> Result<Option<Vec<u8>>> {
        self.tx(|c| {
            Ok(c.query_row(
                "DELETE FROM webui_logins WHERE id=? AND expires>unixepoch() RETURNING binding",
                [id],
                |row| row.get(0),
            )
            .optional()?)
        })
    }

    pub(crate) fn revoke_webui_login(&self, id: &str) -> Result<()> {
        self.tx(|c| {
            c.execute("DELETE FROM webui_logins WHERE id=?", [id])?;
            Ok(())
        })
    }
}
