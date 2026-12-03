// Message input: reply/edit banner, emoji, @mention autocomplete (groups),
// urgent/silent send options, Enter to send.
import 'package:file_selector/file_selector.dart';
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/android_bridge.dart';
import '../../app/app_controller.dart';
import '../../app/chat_controller.dart';
import '../../app/prefs.dart';
import '../../core/core_api.dart';
import '../../l10n/l10n.dart';
import 'emoji_picker.dart';

class Composer extends StatefulWidget {
  const Composer({super.key, required this.chat, required this.conv});

  final ChatController chat;
  final ConversationView conv;

  @override
  State<Composer> createState() => ComposerState();
}

class ComposerState extends State<Composer> {
  final _ctrl = TextEditingController();
  final focus = FocusNode();
  final List<Mention> _mentions = [];
  List<MemberView> _members = [];
  List<MemberView> _suggestions = [];
  int _mentionStart = -1;
  bool _urgent = false;
  bool _silent = false;
  bool _typing = false;
  MessageId? _draftFor;
  LinkPreviewView? _linkPreview;
  String? _previewUrl;
  bool _previewDismissed = false;
  bool _attaching = false;

  ChatController get chat => widget.chat;

  @override
  void initState() {
    super.initState();
    chat.addListener(_onChat);
    _ctrl.addListener(_onText);
    if (widget.conv.kind == ConversationKind.group) _loadMembers();
  }

  Future<void> _loadMembers() async {
    final app = context.read<AppController>();
    try {
      final m = await app.groupMembers(widget.conv.id);
      if (mounted) setState(() => _members = m.where((x) => x.accountId != app.me).toList());
    } on CoreError {
      // Members are only needed for autocomplete.
    }
  }

  @override
  void dispose() {
    chat.removeListener(_onChat);
    _ctrl.dispose();
    focus.dispose();
    super.dispose();
  }

  void _onChat() {
    final target = chat.editing?.id ?? chat.replyTo?.id;
    if (target == _draftFor) return;
    _draftFor = target;
    if (chat.editing != null) {
      _ctrl.text = chat.editing!.text ?? '';
      _ctrl.selection = TextSelection.collapsed(offset: _ctrl.text.length);
    }
    if (target != null) focus.requestFocus();
    setState(() {});
  }

  void _onText() {
    final text = _ctrl.text;
    final typing = text.trim().isNotEmpty;
    if (typing != _typing) {
      _typing = typing;
      chat.setTyping(typing);
    }
    // Drop mentions whose text no longer matches.
    _mentions.removeWhere((m) {
      if (m.start + m.length > text.length) return true;
      final name = context.read<AppController>().nameOf(m.accountId);
      return text.substring(m.start, m.start + m.length) != '@$name';
    });
    _updateSuggestions();
    _maybeFetchPreview();
  }

  void _updateSuggestions() {
    if (_members.isEmpty) return;
    final sel = _ctrl.selection;
    if (!sel.isValid || !sel.isCollapsed) {
      if (_suggestions.isNotEmpty) setState(() => _suggestions = []);
      return;
    }
    final before = _ctrl.text.substring(0, sel.baseOffset);
    final m = RegExp(r'(?:^|\s)@([^\s@]*)$').firstMatch(before);
    final app = context.read<AppController>();
    if (m == null) {
      if (_suggestions.isNotEmpty) setState(() => _suggestions = []);
      return;
    }
    final q = m[1]!.toLowerCase();
    _mentionStart = sel.baseOffset - q.length - 1;
    setState(() {
      _suggestions = _members
          .where((x) => app.nameOf(x.accountId).toLowerCase().contains(q))
          .take(6)
          .toList();
    });
  }

  void _pickMention(MemberView member) {
    final app = context.read<AppController>();
    final name = app.nameOf(member.accountId);
    final sel = _ctrl.selection.baseOffset;
    final text = _ctrl.text;
    final insert = '@$name ';
    final start = _mentionStart;
    final newText = text.replaceRange(start, sel, insert);
    final delta = insert.length - (sel - start);
    // Shift later mentions.
    for (var i = 0; i < _mentions.length; i++) {
      final m = _mentions[i];
      if (m.start >= sel) {
        _mentions[i] = Mention(accountId: m.accountId, start: m.start + delta, length: m.length);
      }
    }
    _mentions.add(Mention(accountId: member.accountId, start: start, length: name.length + 1));
    _ctrl.value = TextEditingValue(
      text: newText,
      selection: TextSelection.collapsed(offset: start + insert.length),
    );
    setState(() => _suggestions = []);
    focus.requestFocus();
  }

  Future<void> _send() async {
    final text = _ctrl.text;
    if (text.trim().isEmpty) return;
    final mentions = List<Mention>.of(_mentions)..sort((a, b) => a.start.compareTo(b.start));
    final urgent = _urgent, silent = _silent;
    final preview = _previewDismissed ? null : _linkPreview;
    _ctrl.clear();
    _mentions.clear();
    setState(() {
      _urgent = false;
      _silent = false;
      _suggestions = [];
      _linkPreview = null;
      _previewUrl = null;
      _previewDismissed = false;
    });
    _typing = false;
    chat.setTyping(false);
    try {
      await chat.send(text, mentions: mentions, urgent: urgent, silent: silent, linkPreview: preview);
    } on CoreError catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      if (_ctrl.text.isEmpty) _ctrl.text = text;
    }
    focus.requestFocus();
  }

  Future<void> _attach(AttachmentKind kind) async {
    if (kind == AttachmentKind.voiceNote) {
      await AndroidBridge.instance.requestPermission('microphone');
    } else if (kind == AttachmentKind.videoNote) {
      await AndroidBridge.instance.requestPermission('camera');
    }
    final group = switch (kind) {
      AttachmentKind.image => const XTypeGroup(label: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif']),
      AttachmentKind.voiceNote => const XTypeGroup(label: 'Audio', extensions: ['ogg', 'opus', 'm4a', 'mp3', 'wav', 'flac']),
      AttachmentKind.videoNote || AttachmentKind.video =>
        const XTypeGroup(label: 'Video', extensions: ['mp4', 'webm', 'mov', 'mkv']),
      AttachmentKind.file => const XTypeGroup(label: 'Files'),
    };
    final file = await openFile(acceptedTypeGroups: [group]);
    if (file == null || !mounted) return;
    setState(() => _attaching = true);
    try {
      final bytes = await file.readAsBytes();
      final mime = file.mimeType ??
          switch (kind) {
            AttachmentKind.image => 'image/jpeg',
            AttachmentKind.voiceNote => 'audio/ogg',
            AttachmentKind.videoNote || AttachmentKind.video => 'video/mp4',
            AttachmentKind.file => 'application/octet-stream',
          };
      await chat.sendAttachment(SendAttachment(
        kind: kind,
        fileName: file.name,
        mimeType: mime,
        data: bytes,
        thumbnail: kind == AttachmentKind.image && bytes.length <= 16384 ? bytes : null,
        caption: _ctrl.text.trim(),
        urgent: _urgent,
        silent: _silent,
      ));
      _ctrl.clear();
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    } finally {
      if (mounted) setState(() => _attaching = false);
    }
  }

  Future<void> _maybeFetchPreview() async {
    final app = context.read<AppController>();
    if (!app.settings.linkPreviews) return;
    final match = RegExp(r'https?://\S+').firstMatch(_ctrl.text);
    final url = match?.group(0);
    if (url == null) {
      if (_linkPreview != null) {
        setState(() {
          _linkPreview = null;
          _previewUrl = null;
          _previewDismissed = false;
        });
      }
      return;
    }
    if (url == _previewUrl) return;
    _previewUrl = url;
    _previewDismissed = false;
    try {
      final lp = await app.core.fetchLinkPreview(url);
      if (mounted && _previewUrl == url) setState(() => _linkPreview = lp);
    } catch (_) {
      // Sender-side link preview is best-effort.
    }
  }

  Future<void> _emoji() async {
    final e = await showEmojiPicker(context);
    if (e == null) return;
    final sel = _ctrl.selection;
    final text = _ctrl.text;
    final at = sel.isValid ? sel.start : text.length;
    final end = sel.isValid ? sel.end : text.length;
    final insert = e.startsWith(':') || e.startsWith('(') || e.startsWith('<') ? '$e ' : e;
    _ctrl.value = TextEditingValue(
      text: text.replaceRange(at, end, insert),
      selection: TextSelection.collapsed(offset: at + insert.length),
    );
    focus.requestFocus();
  }

  KeyEventResult _onKey(FocusNode node, KeyEvent e) {
    if (e is! KeyDownEvent) return KeyEventResult.ignored;
    if (e.logicalKey == LogicalKeyboardKey.escape) {
      if (_suggestions.isNotEmpty) {
        setState(() => _suggestions = []);
        return KeyEventResult.handled;
      }
      if (chat.replyTo != null || chat.editing != null) {
        if (chat.editing != null) _ctrl.clear();
        chat.cancelDraftMode();
        return KeyEventResult.handled;
      }
    }
    final enter = e.logicalKey == LogicalKeyboardKey.enter ||
        e.logicalKey == LogicalKeyboardKey.numpadEnter;
    if (enter && !HardwareKeyboard.instance.isShiftPressed) {
      if (_suggestions.isNotEmpty) {
        _pickMention(_suggestions.first);
        return KeyEventResult.handled;
      }
      if (context.read<UiPrefs>().enterSends) {
        _send();
        return KeyEventResult.handled;
      }
    }
    return KeyEventResult.ignored;
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final t = Theme.of(context);
    if (app.focusComposerFor == widget.conv.id) {
      app.focusComposerFor = null;
      WidgetsBinding.instance.addPostFrameCallback((_) => focus.requestFocus());
    }
    final reply = chat.replyTo, editing = chat.editing;
    final peer = widget.conv.peer == null ? null : app.contact(widget.conv.peer!);
    final blocked = peer?.state == ContactState.blocked;
    if (blocked) {
      return Padding(
        padding: const EdgeInsets.all(16),
        child: Text(context.l10n.blockedComposer,
            textAlign: TextAlign.center, style: t.textTheme.bodySmall),
      );
    }

    return Material(
      color: t.colorScheme.surfaceContainerLow,
      child: SafeArea(
        top: false,
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (_suggestions.isNotEmpty)
              Container(
                constraints: const BoxConstraints(maxHeight: 220),
                decoration: BoxDecoration(
                  border: Border(bottom: BorderSide(color: t.colorScheme.outlineVariant)),
                ),
                child: ListView(
                  shrinkWrap: true,
                  children: [
                    for (final m in _suggestions)
                      ListTile(
                        dense: true,
                        leading: const Icon(Icons.alternate_email, size: 18),
                        title: Text(app.nameOf(m.accountId)),
                        onTap: () => _pickMention(m),
                      ),
                  ],
                ),
              ),
            if (reply != null || editing != null)
              Container(
                padding: const EdgeInsets.fromLTRB(12, 6, 4, 6),
                color: t.colorScheme.surfaceContainer,
                child: Row(children: [
                  Icon(editing != null ? Icons.edit : Icons.reply, size: 18,
                      color: t.colorScheme.primary),
                  const SizedBox(width: 8),
                  Expanded(
                    child: Text(
                      editing != null
                          ? context.l10n.editingMessage
                          : context.l10n.replyingTo(
                              app.nameOf(reply!.sender),
                              isolateIfForeign(reply.text ?? '', Directionality.of(context))),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                  ),
                  IconButton(
                    tooltip: context.l10n.cancel,
                    icon: const Icon(Icons.close, size: 18),
                    onPressed: () {
                      if (editing != null) _ctrl.clear();
                      chat.cancelDraftMode();
                    },
                  ),
                ]),
              ),
            if (_urgent || _silent)
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 6, 12, 0),
                child: Row(children: [
                  if (_urgent)
                    InputChip(
                      label: Text(context.l10n.urgent),
                      avatar: const Icon(Icons.priority_high, size: 16),
                      onDeleted: () => setState(() => _urgent = false),
                    ),
                  if (_urgent && _silent) const SizedBox(width: 6),
                  if (_silent)
                    InputChip(
                      label: Text(context.l10n.silent),
                      avatar: const Icon(Icons.notifications_off_outlined, size: 16),
                      onDeleted: () => setState(() => _silent = false),
                    ),
                ]),
              ),
            if (_linkPreview != null && !_previewDismissed && editing == null)
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
                color: t.colorScheme.surfaceContainer,
                child: Row(
                  children: [
                    const Icon(Icons.link, size: 16),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        '${_linkPreview!.title} · ${_linkPreview!.url}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: t.textTheme.bodySmall,
                      ),
                    ),
                    IconButton(
                      tooltip: 'Remove link preview',
                      icon: const Icon(Icons.close, size: 16),
                      onPressed: () => setState(() => _previewDismissed = true),
                    ),
                  ],
                ),
              ),
            Padding(
              padding: const EdgeInsets.fromLTRB(4, 6, 6, 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.end,
                children: [
                  if (editing == null)
                    PopupMenuButton<AttachmentKind>(
                      tooltip: 'Attach media or file',
                      icon: _attaching
                          ? const SizedBox(
                              width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                          : const Icon(Icons.attach_file),
                      onSelected: _attach,
                      itemBuilder: (_) => const [
                        PopupMenuItem(value: AttachmentKind.image, child: Text('Photo / image')),
                        PopupMenuItem(value: AttachmentKind.file, child: Text('File')),
                        PopupMenuItem(value: AttachmentKind.voiceNote, child: Text('Voice note')),
                        PopupMenuItem(value: AttachmentKind.videoNote, child: Text('Video note')),
                      ],
                    ),
                  IconButton(
                    tooltip: context.l10n.emoji,
                    icon: const Icon(Icons.emoji_emotions_outlined),
                    onPressed: _emoji,
                  ),
                  Expanded(
                    child: Focus(
                      onKeyEvent: _onKey,
                      child: TextField(
                        key: const ValueKey('composer'),
                        controller: _ctrl,
                        focusNode: focus,
                        minLines: 1,
                        maxLines: 6,
                        textCapitalization: TextCapitalization.sentences,
                        keyboardType: TextInputType.multiline,
                        decoration: InputDecoration(
                          hintText: editing != null ? context.l10n.editMessageHint : context.l10n.typeMessageHint,
                          isDense: true,
                          border: const OutlineInputBorder(),
                          contentPadding:
                              const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
                        ),
                      ),
                    ),
                  ),
                  if (editing == null)
                    PopupMenuButton<String>(
                      tooltip: context.l10n.sendOptions,
                      icon: const Icon(Icons.tune),
                      onSelected: (v) => setState(() {
                        if (v == 'urgent') _urgent = !_urgent;
                        if (v == 'silent') _silent = !_silent;
                      }),
                      itemBuilder: (_) => [
                        CheckedPopupMenuItem(
                          value: 'urgent',
                          checked: _urgent,
                          child: Text(context.l10n.urgentOption),
                        ),
                        CheckedPopupMenuItem(
                          value: 'silent',
                          checked: _silent,
                          child: Text(context.l10n.silentOption),
                        ),
                      ],
                    ),
                  IconButton.filled(
                    tooltip: editing != null ? context.l10n.saveEdit : context.l10n.send,
                    icon: Icon(editing != null ? Icons.check : Icons.send),
                    onPressed: _send,
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}
