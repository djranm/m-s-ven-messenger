use super::{ConversationId, Core, MessageId};
use crate::{
    error::{CoreError, Result},
    messages,
    storage::now_ms,
    webxdc::updates,
};

impl Core {
    /// Read the retained JSON payloads of one attachment instance, without sender or chat metadata.
    pub fn webxdc_updates(
        &self,
        conv: ConversationId,
        attachment: MessageId,
    ) -> Result<Vec<String>> {
        let db = self.sh.db()?;
        updates::read(db.store.conn(), &conv, &attachment, now_ms())
    }

    /// Append an opaque document update and queue it for MLS delivery to this conversation.
    pub fn append_webxdc_update(
        &self,
        conv: ConversationId,
        attachment: MessageId,
        payload_json: String,
    ) -> Result<()> {
        let db = self.sh.db()?;
        let device = db.ident()?.device_id;
        db.store.tx(|c| {
            if messages::conversation_state(c, &conv)? != Some(messages::STATE_ACTIVE) {
                return Err(CoreError::forbidden("webxdc conversation is not writable"));
            }
            updates::append(c, &conv, &attachment, &device, payload_json, now_ms())
        })?;
        self.sh.wake.notify_one();
        Ok(())
    }
}
