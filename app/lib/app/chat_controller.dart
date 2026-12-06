// Per-conversation state: the loaded message window, reply/edit drafts,
// jump-to-message and read markers.
import 'dart:async';

import 'package:flutter/foundation.dart';

import '../core/core_api.dart';
import 'app_controller.dart';

class ChatController extends ChangeNotifier {
  ChatController(this.app, this.id);

  final AppController app;
  final ConversationId id;

  static const pageSize = 50;

  List<MessageView> messages = [];
  bool loading = true;
  bool hasOlder = true;

  /// False after jumping into history; new messages then wait for
  /// "jump to latest".
  bool atLatest = true;

  /// Message to scroll to and highlight (search hit, permalink, reply quote).
  MessageId? highlight;

  /// First unread message when the chat was opened ("New messages" divider).
  MessageId? firstUnread;

  /// A reply draft can outlive its preview (pagination, sync, or deletion).
  MessageId? get replyToId => _replyToId;
  MessageId? _replyToId;
  MessageView? get replyTo => _replyTo;
  MessageView? _replyTo;
  int _replyRevision = 0;
  MessageView? editing;

  /// Bumped when the view should scroll to [highlight].
  int scrollRequest = 0;

  String? error;
  bool _disposed = false;

  void _notify() {
    if (!_disposed) notifyListeners();
  }

  @override
  void dispose() {
    _disposed = true;
    super.dispose();
  }

  Future<void> load() async {
    loading = true;
    _notify();
    try {
      final unread = app.conversation(id)?.unread ?? 0;
      messages = await app.core.messages(id, limit: pageSize);
      hasOlder = messages.length >= pageSize;
      atLatest = true;
      if (unread > 0) {
        final incoming = messages.where((m) => m.sender != app.me).toList();
        if (incoming.length >= unread) firstUnread = incoming[incoming.length - unread].id;
      }
      error = null;
    } on CoreError catch (e) {
      error = e.message;
    }
    loading = false;
    _notify();
  }

  Future<void> loadOlder() async {
    if (!hasOlder || messages.isEmpty || loading) return;
    loading = true;
    final older = await app.core.messages(id, before: messages.first.id, limit: pageSize);
    hasOlder = older.length >= pageSize;
    messages = [...older, ...messages];
    loading = false;
    _notify();
  }

  void _checkLatest() {
    final last = app.conversation(id)?.lastMessage?.id;
    atLatest = last == null || messages.any((m) => m.id == last);
  }

  Future<void> jumpToMessage(MessageId msg) async {
    if (!messages.any((m) => m.id == msg)) {
      messages = await app.core.messagesAround(id, messageId: msg, limit: pageSize);
      hasOlder = true;
      _checkLatest();
    }
    highlight = msg;
    scrollRequest++;
    _notify();
  }

  Future<void> jumpToDate(DateTime day) async {
    final around = await app.core.messagesAround(id,
        atTime: DateTime(day.year, day.month, day.day).millisecondsSinceEpoch, limit: pageSize);
    if (around.isEmpty) return;
    messages = around;
    hasOlder = true;
    _checkLatest();
    final target = around.firstWhere(
        (m) => m.sentAt >= DateTime(day.year, day.month, day.day).millisecondsSinceEpoch,
        orElse: () => around.last);
    highlight = target.id;
    scrollRequest++;
    _notify();
  }

  Future<void> jumpToLatest() async {
    highlight = null;
    await load();
  }

  void clearHighlight() {
    if (highlight == null) return;
    highlight = null;
    _notify();
  }

  // Core events -------------------------------------------------------------

  void onAdded(MessageView m) {
    final add = atLatest && !messages.any((x) => x.id == m.id);
    final updateReply = m.id == replyToId;
    if (add) messages = [...messages, m];
    if (updateReply) _setReply(m.id, m);
    if (add || updateReply) _notify();
  }

  void onUpdated(MessageView m) {
    final i = messages.indexWhere((x) => x.id == m.id);
    final updateReply = m.id == replyToId;
    final stopEditing = editing?.id == m.id && m.deleted;
    if (i >= 0) messages = [...messages]..[i] = m;
    if (updateReply) _setReply(m.id, m);
    if (stopEditing) editing = null;
    if (i >= 0 || updateReply || stopEditing) _notify();
  }

  void onRemoved(MessageId mid) {
    final before = messages.length;
    messages = messages.where((m) => m.id != mid).toList();
    final updateReply = replyToId == mid;
    final stopEditing = editing?.id == mid;
    if (updateReply) _setReply(mid, null);
    if (stopEditing) editing = null;
    if (messages.length != before || updateReply || stopEditing) _notify();
  }

  int draftRefresh = 0;

  void refreshDraft() {
    draftRefresh++;
    _notify();
  }

  Future<Draft?> readDraft() => app.core.draft(id);

  Future<void> saveDraft(Draft? draft) => app.core.setDraft(id, draft);

  void startReply(MessageView m) {
    editing = null;
    _setReply(m.id, m);
    _notify();
  }

  void restoreReply(MessageId? target) {
    if (replyToId == target && editing == null) return;
    final preview = messages.where((m) => m.id == target && m.conv == id).firstOrNull;
    editing = null;
    _setReply(target, preview);
    final revision = _replyRevision;
    _notify();
    if (target != null && preview == null) {
      unawaited(_loadReplyPreview(target, revision));
    }
  }

  void _setReply(MessageId? target, MessageView? preview) {
    _replyToId = target;
    _replyTo = preview;
    _replyRevision++;
  }

  Future<MessageView?> _findReplyTarget(MessageId target) async {
    try {
      final around = await app.core.messagesAround(id, messageId: target, limit: 1);
      return around.where((m) => m.id == target && m.conv == id).firstOrNull;
    } on CoreError catch (e) {
      if (e.kind != CoreErrorKind.notFound) rethrow;
      return null;
    }
  }

  Future<void> _loadReplyPreview(MessageId target, int revision) async {
    try {
      final preview = await _findReplyTarget(target);
      if (_disposed || revision != _replyRevision || preview == null) return;
      _replyTo = preview;
      _notify();
    } on CoreError {
      // Preview lookup is best-effort. Keep the ID and retry on send.
    }
  }

  Future<void> checkReplyTarget(MessageId reply) async {
    final revision = _replyRevision;
    var target = await _findReplyTarget(reply);
    if (replyToId == reply) {
      if (revision != _replyRevision) {
        // A message event superseded the lookup while it was in flight.
        target = replyTo;
      } else if (!_disposed && target != replyTo) {
        _setReply(reply, target);
        _notify();
      }
    }
    if (target?.deleted == true) {
      throw CoreError(CoreErrorKind.notFound, app.l10n.messageDeleted);
    }
    if (target == null || target.body is SystemBody) {
      throw CoreError(CoreErrorKind.notFound, app.l10n.messageUnavailable);
    }
  }

  void startEdit(MessageView m) {
    _setReply(null, null);
    editing = m;
    _notify();
  }

  void cancelDraftMode() {
    _setReply(null, null);
    editing = null;
    _notify();
  }

  void _finishReply(MessageId? reply) {
    if (reply != null && replyToId == reply && editing == null) {
      cancelDraftMode();
    }
  }

  // Commands ----------------------------------------------------------------

  Future<void> send(
    String text, {
    List<Mention> mentions = const [],
    bool urgent = false,
    bool silent = false,
    LinkPreviewView? linkPreview,
    Future<void>? draftSaved,
  }) async {
    final body = text.trim();
    if (body.isEmpty) return;
    // Capture the outgoing mode before any async draft write or timeline load.
    final edit = editing;
    final reply = replyToId;
    if (draftSaved != null) await draftSaved;
    if (edit != null) {
      if (editing?.id == edit.id) {
        editing = null;
        _notify();
      }
      await app.core.edit(id, edit.id, body);
      return;
    }
    if (!atLatest) await jumpToLatest();
    if (reply != null) await checkReplyTarget(reply);
    await app.core.sendText(
      id,
      SendText(
        body: body,
        replyTo: reply,
        mentions: mentions,
        urgent: urgent,
        silent: silent,
        linkPreview: linkPreview,
      ),
    );
    firstUnread = null;
    _finishReply(reply);
  }

  Future<void> sendAttachment(SendAttachment att) async {
    final draftReply = replyToId;
    final reply = att.replyTo ?? draftReply;
    if (!atLatest) await jumpToLatest();
    if (reply != null) await checkReplyTarget(reply);
    await app.core.sendAttachment(
      id,
      SendAttachment(
        kind: att.kind,
        fileName: att.fileName,
        mimeType: att.mimeType,
        data: att.data,
        thumbnail: att.thumbnail,
        width: att.width,
        height: att.height,
        durationMs: att.durationMs,
        waveform: att.waveform,
        caption: att.caption,
        replyTo: reply,
        urgent: att.urgent,
        silent: att.silent,
      ),
    );
    firstUnread = null;
    _finishReply(draftReply);
  }

  Future<void> markReadLatest() async {
    for (final m in messages.reversed) {
      if (m.sender != app.me) {
        await app.core.markRead(id, m.id);
        return;
      }
    }
  }

  Future<void> setTyping(bool typing) async {
    if (!app.settings.typingIndicators) return;
    unawaited(app.core.setTyping(id, typing));
  }
}
