// Message input: reply/edit banner, emoji, @mention autocomplete (groups),
// urgent/silent send options, Enter to send.
import 'dart:async';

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
import '../webxdc/webxdc.dart';
import 'emoji_picker.dart';
import 'giphy_client.dart';
import 'giphy_picker.dart';
import 'location.dart';
import 'shared_object_codec.dart';
import 'shared_object_widgets.dart';

class Composer extends StatefulWidget {
  const Composer({super.key, required this.chat, required this.conv, this.sendGiphyGif});

  final ChatController chat;
  final ConversationView conv;
  final Future<void> Function(String gifId)? sendGiphyGif;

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
  MessageId? _draftReply;
  MessageId? _draftEdit;
  MessageView? _replyPreview;
  LinkPreviewView? _linkPreview;
  String? _previewUrl;
  bool _previewDismissed = false;
  bool _attaching = false;
  bool _pickingGif = false;
  bool _applyingDraft = false;
  bool _sending = false;
  String _draftText = '';
  Timer? _draftTimer;
  Future<void> _savingDraft = Future<void>.value();
  int _draftRevision = 0;
  int _draftRefresh = 0;
  bool _draftDirty = false;
  Draft? _beforeEdit;

  ChatController get chat => widget.chat;

  @override
  void initState() {
    super.initState();
    _draftReply = chat.replyToId;
    _replyPreview = chat.replyTo;
    _draftRefresh = chat.draftRefresh;
    chat.addListener(_onChat);
    _ctrl.addListener(_onText);
    if (widget.conv.kind == ConversationKind.group) _loadMembers();
    unawaited(_restoreDraft());
  }

  Future<void> _restoreDraft() async {
    final revision = _draftRevision;
    final refresh = chat.draftRefresh;
    if (_draftDirty || _sending || chat.editing != null) return;
    try {
      final draft = await chat.readDraft();
      if (!mounted ||
          revision != _draftRevision ||
          refresh != chat.draftRefresh ||
          _draftDirty ||
          _sending ||
          chat.editing != null) {
        return;
      }
      _applyDraft(draft);
    } on CoreError {
      return;
    }
  }

  void _applyDraft(Draft? draft) {
    _applyingDraft = true;
    try {
      final text = draft?.text ?? '';
      if (_ctrl.text != text) {
        _ctrl.value = TextEditingValue(text: text,
            selection: TextSelection.collapsed(offset: text.length));
        _suggestions = [];
        _linkPreview = null;
        _previewUrl = null;
        _previewDismissed = false;
      }
      _draftText = text;
      _mentions..clear()..addAll(draft?.mentions ?? const []);
      chat.restoreReply(draft?.replyTo);
    } finally {
      _applyingDraft = false;
    }
    if (mounted) setState(() {});
  }

  Draft? _currentDraft(MessageId? reply) => _ctrl.text.isEmpty && reply == null
      ? null
      : Draft(_ctrl.text, replyTo: reply,
          mentions: List<Mention>.of(_mentions)..sort((a, b) => a.start.compareTo(b.start)));

  Future<void> _writeDraft(Draft? draft) {
    final revision = _draftRevision;
    return _savingDraft = _savingDraft.then((_) async {
      try {
        await chat.saveDraft(draft);
        if (revision == _draftRevision) _draftDirty = false;
      } on CoreError catch (e) {
        if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    });
  }

  void _scheduleDraft() {
    if (_applyingDraft || _sending || chat.editing != null) return;
    _draftDirty = true;
    _draftRevision++;
    _draftTimer?.cancel();
    _draftTimer = Timer(const Duration(milliseconds: 350), () {
      _draftTimer = null;
      unawaited(_writeDraft(_currentDraft(chat.replyToId)));
    });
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
    if (_draftTimer != null) {
      _draftTimer!.cancel();
      if (chat.editing == null && !_sending) unawaited(_writeDraft(_currentDraft(chat.replyToId)));
    }
    _ctrl.dispose();
    focus.dispose();
    super.dispose();
  }

  void _onChat() {
    if (chat.draftRefresh != _draftRefresh) {
      _draftRefresh = chat.draftRefresh;
      unawaited(_restoreDraft());
    }
    final editing = chat.editing;
    final reply = chat.replyToId;
    final previousEdit = _draftEdit;
    final previousReply = _draftReply;
    final previewChanged = _replyPreview != chat.replyTo;
    _replyPreview = chat.replyTo;
    if (editing?.id == previousEdit && reply == previousReply) {
      if (previewChanged) setState(() {});
      return;
    }
    _draftEdit = editing?.id;
    _draftReply = reply;
    if (editing != null) {
      if (previousEdit == null) {
        _beforeEdit = _currentDraft(previousReply);
        if (_draftTimer != null) {
          _draftTimer!.cancel();
          _draftTimer = null;
          unawaited(_writeDraft(_beforeEdit));
        }
      }
      _ctrl.text = editing.text ?? '';
      _ctrl.selection = TextSelection.collapsed(offset: _ctrl.text.length);
    } else if (previousEdit != null) {
      final draft = _beforeEdit;
      _beforeEdit = null;
      _applyDraft(reply == null ? draft : Draft(draft?.text ?? '',
          replyTo: reply, mentions: draft?.mentions ?? const []));
      if (reply != null) _scheduleDraft();
    } else {
      _scheduleDraft();
    }
    if ((editing != null || reply != null) && !_applyingDraft) focus.requestFocus();
    setState(() {});
  }

  void _onText() {
    final text = _ctrl.text;
    if (_applyingDraft) return;
    if (text != _draftText) {
      _draftText = text;
      _scheduleDraft();
    }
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
    if (text.trim().isEmpty || _sending) return;
    final editing = chat.editing != null;
    final outgoingDraft = _currentDraft(chat.replyToId);
    _sending = true;
    _draftTimer?.cancel();
    _draftTimer = null;
    final retainedDraft = editing ? null : _writeDraft(outgoingDraft);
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
      await chat.send(text, mentions: mentions, urgent: urgent, silent: silent,
          linkPreview: preview, draftSaved: retainedDraft);
      if (!editing && (!mounted || _currentDraft(chat.replyToId) == null)) {
        await _writeDraft(null);
      }
    } on CoreError catch (e) {
      if (!mounted) return;
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      if (!editing && _ctrl.text.isEmpty) {
        _ctrl.text = text;
        _mentions..clear()..addAll(mentions);
      }
    } finally {
      _sending = false;
      if (mounted && _currentDraft(chat.replyToId) != null) _scheduleDraft();
    }
    if (mounted) focus.requestFocus();
  }

  Future<void> _createSharedObject() => showSharedObjectCreatePicker(context,
      members: [for (final member in _members) SharedObjectMember(id: member.accountId.toString(),
          displayName: chat.app.nameOf(member.accountId))],
      onCreate: (init) async { await chat.app.core.createSharedObject(chat.id, encodeSharedObjectInit(init)); });

  Future<void> _attachBatch() async {
    final files = await openFiles();
    if (!mounted || files.isEmpty || _attaching) return;
    if (files.length > 10) {
      ScaffoldMessenger.of(context).showSnackBar(const SnackBar(content: Text('Select up to 10 files.')));
      return;
    }
    final confirmed = await showDialog<bool>(context: context, builder: (ctx) => SimpleDialog(
      title: const Text('Send these files?'),
      children: [
        for (final file in files) ListTile(title: Text(file.name)),
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(ctx.l10n.cancel)),
        FilledButton(onPressed: () => Navigator.pop(ctx, true), child: Text(ctx.l10n.send)),
      ],
    ));
    if (!mounted || confirmed != true) return;
    setState(() => _attaching = true);
    final app = chat.app;
    final conv = chat.id;
    final names = <String>[];
    final attachments = <SendAttachment>[];
    final failed = <String>[];
    final stages = ValueNotifier<Map<int, String>>({});
    var total = 0;
    try {
      for (final file in files) {
        try {
          final length = await file.length();
          if (length == 0 || total + length > 100 * 1024 * 1024) {
            failed.add('${file.name}: empty file or batch limit exceeded');
            continue;
          }
          final data = await file.readAsBytes();
          if (total + data.length > 100 * 1024 * 1024) {
            failed.add('${file.name}: batch limit exceeded');
            continue;
          }
          total += data.length;
          names.add(file.name);
          attachments.add(SendAttachment(kind: AttachmentKind.file, fileName: file.name,
              mimeType: file.mimeType ?? 'application/octet-stream', data: data));
        } on Exception {
          failed.add('${file.name}: could not read file');
        }
      }
      if (!mounted) return;
      if (attachments.isNotEmpty) {
        final reply = chat.replyToId;
        final navigator = Navigator.of(context);
        final route = DialogRoute<void>(context: context, barrierDismissible: false,
          builder: (_) => PopScope(canPop: false, child: AlertDialog(
            title: const Text('Uploading files'),
            content: ValueListenableBuilder(valueListenable: stages, builder: (_, values, _) =>
              SingleChildScrollView(child: Column(mainAxisSize: MainAxisSize.min, children: [
                for (final (i, name) in names.indexed)
                  ListTile(title: Text(name), subtitle: Text(values[i] ?? 'Waiting')),
              ]))),
          )));
        unawaited(navigator.push(route));
        try {
          if (reply != null) await chat.checkReplyTarget(reply);
          final result = await app.core.sendBatchAttachments(conv, attachments,
            replyTo: reply, urgent: _urgent, silent: _silent,
            onProgress: (index, stage, error) {
              stages.value = {...stages.value, index: error == null ? stage : '$stage: $error'};
            });
          for (final failure in result.failures.entries) {
            failed.add('${names[failure.key]}: ${failure.value}');
          }
          if (mounted && result.messageId != null && reply != null && chat.replyToId == reply) {
            chat.cancelDraftMode();
          }
        } finally {
          if (navigator.mounted && route.isActive) navigator.removeRoute(route);
        }
      }
      if (mounted && failed.isNotEmpty) {
        await showDialog<void>(context: context, builder: (ctx) => AlertDialog(
          title: const Text('Files not sent'),
          content: SingleChildScrollView(child: Text(failed.join('\n'))),
          actions: [TextButton(onPressed: () => Navigator.pop(ctx), child: Text(ctx.l10n.ok))],
        ));
      }
    } on CoreError catch (e) {
      if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
    } finally {
      stages.dispose();
      if (mounted) setState(() => _attaching = false);
    }
  }

  Future<void> _attachViewOnce() async {
    final file = await openFile(acceptedTypeGroups: const [XTypeGroup(
      label: 'Images', extensions: ['png', 'jpg', 'jpeg', 'webp', 'gif'],
    )]);
    if (file == null || !mounted || _attaching || chat.replyToId != null) return;
    setState(() => _attaching = true);
    try {
      if (await file.length() > 20 * 1024 * 1024) {
        throw const CoreError(CoreErrorKind.invalidInput, 'Image exceeds the 20 MiB limit');
      }
      final bytes = await file.readAsBytes();
      if (mounted && chat.replyToId == null) await chat.app.core.sendViewOnce(chat.id, bytes);
    } on CoreError catch (e) {
      if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
    } finally {
      if (mounted) setState(() => _attaching = false);
    }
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
      if (isWebxdcAttachment(file.name, file.mimeType ?? '') &&
          await file.length() > maxWebxdcPackageBytes) {
        throw const CoreError(CoreErrorKind.invalidInput, 'Webxdc packages are limited to 8 MiB.');
      }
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

  Future<void> _shareWhiteboard() async {
    if (_attaching) return;
    setState(() => _attaching = true);
    try {
      final bytes = await bundledWhiteboard();
      if (!mounted) return;
      await chat.sendAttachment(SendAttachment(
        kind: AttachmentKind.file,
        fileName: 'whiteboard.xdc',
        mimeType: webxdcMimeType,
        data: bytes,
        caption: _ctrl.text.trim(),
        urgent: _urgent,
        silent: _silent,
      ));
      if (mounted) _ctrl.clear();
    } on CoreError catch (e) {
      if (mounted) ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
    } on Exception {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Could not share the whiteboard.')),
        );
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

  Future<void> _pickGif() async {
    final sendGif = widget.sendGiphyGif;
    if (sendGif == null ||
        _pickingGif ||
        chat.editing != null ||
        chat.replyToId != null ||
        _urgent ||
        _silent) {
      return;
    }
    final conv = widget.conv.id;
    setState(() => _pickingGif = true);
    try {
      final gifId = await showGiphyPicker(context);
      if (!mounted ||
          widget.conv.id != conv ||
          gifId == null ||
          chat.editing != null ||
          chat.replyToId != null ||
          _urgent ||
          _silent) {
        return;
      }
      final peer = widget.conv.peer;
      if (peer != null &&
          context.read<AppController>().contact(peer)?.state == ContactState.blocked) {
        return;
      }
      await sendGif(gifId);
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
    } finally {
      if (mounted) setState(() => _pickingGif = false);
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
      if (chat.replyToId != null || chat.editing != null) {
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

  String _replyLabel(BuildContext context, AppController app, MessageView? reply) {
    if (reply?.deleted == true) return context.l10n.messageDeleted;
    if (reply == null || reply.body is SystemBody) return context.l10n.messageUnavailable;
    return context.l10n.replyingTo(app.nameOf(reply.sender),
        isolateIfForeign(reply.text ?? '', Directionality.of(context)));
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
    final replying = chat.replyToId != null;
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
            if (replying || editing != null)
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
                          : _replyLabel(context, app, reply),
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
                    PopupMenuButton<VoidCallback>(
                      tooltip: 'Attach media or file',
                      icon: _attaching
                          ? const SizedBox(
                              width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                          : const Icon(Icons.attach_file),
                      onSelected: (action) => action(),
                      itemBuilder: (_) => [
                        PopupMenuItem(
                          value: () => _attach(AttachmentKind.image),
                          child: const Text('Photo / image'),
                        ),
                        PopupMenuItem(
                          value: () => _attach(AttachmentKind.file),
                          child: const Text('File'),
                        ),
                        PopupMenuItem(value: _attachBatch, child: const Text('Multiple files')),
                        PopupMenuItem(
                          value: _shareWhiteboard,
                          enabled: !_attaching,
                          child: const Text('Share whiteboard'),
                        ),
                        if (widget.conv.kind != ConversationKind.self)
                          PopupMenuItem(
                            value: _attachViewOnce,
                            enabled: !replying && !_urgent && !_silent,
                            child: const Text('View-once photo'),
                          ),
                        PopupMenuItem(
                          value: () => _attach(AttachmentKind.voiceNote),
                          child: const Text('Voice note'),
                        ),
                        PopupMenuItem(
                          value: () => _attach(AttachmentKind.videoNote),
                          child: const Text('Video note'),
                        ),
                        PopupMenuItem(
                          value: () => showLocationShareDialog(context, chat: chat),
                          child: const Text('Share location'),
                        ),
                        PopupMenuItem(value: _createSharedObject, child: const Text('Shared object')),
                        if (giphySearchApiKey.isNotEmpty && widget.sendGiphyGif != null)
                          PopupMenuItem(
                            value: _pickGif,
                            enabled: !_pickingGif && !replying && !_urgent && !_silent,
                            child: Text(context.l10n.giphyPickerTitle),
                          ),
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
