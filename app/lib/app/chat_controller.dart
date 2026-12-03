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

  MessageView? replyTo;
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
    if (!atLatest || messages.any((x) => x.id == m.id)) return;
    messages = [...messages, m];
    _notify();
  }

  void onUpdated(MessageView m) {
    final i = messages.indexWhere((x) => x.id == m.id);
    if (i < 0) return;
    messages = [...messages]..[i] = m;
    if (editing?.id == m.id && m.deleted) editing = null;
    _notify();
  }

  void onRemoved(MessageId mid) {
    final before = messages.length;
    messages = messages.where((m) => m.id != mid).toList();
    if (replyTo?.id == mid) replyTo = null;
    if (editing?.id == mid) editing = null;
    if (messages.length != before) _notify();
  }

  // Drafts ------------------------------------------------------------------

  void startReply(MessageView m) {
    editing = null;
    replyTo = m;
    _notify();
  }

  void startEdit(MessageView m) {
    replyTo = null;
    editing = m;
    _notify();
  }

  void cancelDraftMode() {
    replyTo = null;
    editing = null;
    _notify();
  }

  // Commands ----------------------------------------------------------------

  Future<void> send(
    String text, {
    List<Mention> mentions = const [],
    bool urgent = false,
    bool silent = false,
    LinkPreviewView? linkPreview,
  }) async {
    final body = text.trim();
    if (body.isEmpty) return;
    final edit = editing;
    if (edit != null) {
      editing = null;
      _notify();
      await app.core.edit(id, edit.id, body);
      return;
    }
    final reply = replyTo;
    replyTo = null;
    _notify();
    if (!atLatest) await jumpToLatest();
    await app.core.sendText(
      id,
      SendText(
        body: body,
        replyTo: reply?.id,
        mentions: mentions,
        urgent: urgent,
        silent: silent,
        linkPreview: linkPreview,
      ),
    );
    firstUnread = null;
  }

  Future<void> sendAttachment(SendAttachment att) async {
    final reply = replyTo;
    replyTo = null;
    _notify();
    if (!atLatest) await jumpToLatest();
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
        replyTo: att.replyTo ?? reply?.id,
        urgent: att.urgent,
        silent: att.silent,
      ),
    );
    firstUnread = null;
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
