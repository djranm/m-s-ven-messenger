// One row in a chat: bubble, nudge, or system line.
import 'dart:async';
import 'dart:io';
import 'dart:typed_data';

import 'package:file_selector/file_selector.dart';
import 'package:just_audio/just_audio.dart';
import 'package:material_ui/material_ui.dart';
import 'package:path_provider/path_provider.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/prefs.dart';
import '../../app/theme.dart';
import '../../core/core_api.dart';
import '../webxdc/webxdc.dart';
import 'emoji_picker.dart';
import 'giphy_picker.dart';
import 'location.dart';
import 'shared_object_codec.dart';
import 'shared_object_widgets.dart';
import 'markdown.dart';
import '../../l10n/l10n.dart';

/// Actions from the message menu: `reply`, `edit`, `history`, `copy`, `link`,
/// `retry`, `delete_me`, `delete_all`, `react:<emoji>`, `react_more`.
typedef MessageActionHandler = void Function(MessageView m, String action);

class MessageTile extends StatelessWidget {
  const MessageTile({
    super.key,
    required this.message,
    required this.isGroup,
    required this.showSender,
    required this.onAction,
    required this.onQuoteTap,
    required this.onLink,
    this.highlighted = false,
    this.canPinMessages = false,
  });

  final MessageView message;
  final bool isGroup;
  final bool canPinMessages;
  final bool showSender;
  final bool highlighted;
  final MessageActionHandler onAction;
  final void Function(MessageId id) onQuoteTap;
  final void Function(String url) onLink;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    final m = message;
    final t = Theme.of(context);
    switch (m.body) {
      case SystemBody(:final event):
        final warn = event is KeyChanged;
        return _centered(
          context,
          icon: warn ? Icons.shield_outlined : Icons.info_outline,
          text: systemEventText(context.l10n, event, app.nameOf),
          color: warn ? t.colorScheme.error : null,
        );
      case NudgeBody():
        return _centered(
          context,
          icon: Icons.vibration,
          text: m.sender == app.me
              ? context.l10n.youSentNudge
              : context.l10n.nudgeReceived(app.nameOf(m.sender)),
          time: m.sentAt,
          bold: true,
        );
      default:
        return _Bubble(
          message: m,
          isGroup: isGroup,
          canPinMessages: canPinMessages,
          showSender: showSender,
          highlighted: highlighted,
          onAction: onAction,
          onQuoteTap: onQuoteTap,
          onLink: onLink,
        );
    }
  }

  Widget _centered(BuildContext context,
      {required IconData icon, required String text, Color? color, int? time, bool bold = false}) {
    final t = Theme.of(context);
    final c = color ?? t.colorScheme.onSurfaceVariant;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 6, horizontal: 24),
      child: Row(
        mainAxisAlignment: MainAxisAlignment.center,
        children: [
          Icon(icon, size: 16, color: c),
          const SizedBox(width: 6),
          Flexible(
            child: Text(
              time == null ? text : '$text  ·  ${formatClock(time)}',
              textAlign: TextAlign.center,
              style: t.textTheme.bodySmall
                  ?.copyWith(color: c, fontWeight: bold ? FontWeight.w600 : null),
            ),
          ),
        ],
      ),
    );
  }
}

class _Bubble extends StatelessWidget {
  const _Bubble({
    required this.message,
    required this.isGroup,
    required this.canPinMessages,
    required this.showSender,
    required this.highlighted,
    required this.onAction,
    required this.onQuoteTap,
    required this.onLink,
  });

  final MessageView message;
  final bool isGroup;
  final bool canPinMessages;
  final bool showSender;
  final bool highlighted;
  final MessageActionHandler onAction;
  final void Function(MessageId id) onQuoteTap;
  final void Function(String url) onLink;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    final emoticons = context.select<UiPrefs, bool>((p) => p.emoticons);
    final t = Theme.of(context);
    final p = MsvPalette.of(context);
    final m = message;
    final mine = m.sender == app.me;
    final fg = mine ? p.onMine : p.onTheirs;
    final bg = mine ? p.mine : p.theirs;
    final mentionsMe = !mine && m.mentions.any((x) => x.accountId == app.me);
    final r = Radius.circular(p.bubbleRadius);
    final small = t.textTheme.bodySmall?.copyWith(color: fg.withValues(alpha: 0.75));

    final Widget body;
    if (m.deleted) {
      body = Text(context.l10n.messageDeleted,
          style: TextStyle(color: fg.withValues(alpha: 0.7), fontStyle: FontStyle.italic));
    } else if (m.body is UnsupportedBody) {
      body = Text(context.l10n.messageUnsupported,
          style: TextStyle(color: fg.withValues(alpha: 0.7), fontStyle: FontStyle.italic));
    } else if (m.body case GiphyGifBody(:final gifId)) {
      body = GiphyGifMedia(key: ValueKey(m.id), gifId: gifId);
    } else if (m.body is SharedObjectBody) {
      body = _SharedObjectMessage(key: ValueKey(m.id), message: m);
    } else if (m.body case final ViewOnceBody media) {
      body = _ViewOncePhoto(message: m, media: media, mine: mine);
    } else if (m.body case final LocationBody location) {
      body = LocationMessage(body: location, color: fg, messageExpiry: m.expiresAt);
    } else if (m.body case BatchAttachmentBody(:final files)) {
      body = Column(mainAxisSize: MainAxisSize.min, crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          for (final file in files) _AttachmentView(key: ValueKey(file.index),
            conv: m.conv, messageId: m.id, batchIndex: file.index, attachment: file.attachment, fg: fg),
        ]);
    } else if (m.body is AttachmentBody) {
      final ab = m.body as AttachmentBody;
      body = _AttachmentView(
        conv: m.conv,
        messageId: m.id,
        attachment: ab.attachment,
        fg: fg,
      );
    } else {
      final tb = m.body as TextBody;
      final textWidget = MessageText(
        body: tb.body,
        markdown: tb.markdown,
        mentions: m.mentions,
        emoticons: emoticons,
        me: app.me,
        onLink: onLink,
        style: t.textTheme.bodyMedium?.copyWith(color: fg),
      );
      body = tb.linkPreview == null
          ? textWidget
          : Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              mainAxisSize: MainAxisSize.min,
              children: [
                textWidget,
                const SizedBox(height: 6),
                _LinkPreviewCard(preview: tb.linkPreview!, fg: fg, onLink: onLink),
              ],
            );
    }

    final bubble = Container(
      constraints: const BoxConstraints(maxWidth: 560),
      padding: const EdgeInsets.fromLTRB(12, 8, 12, 6),
      decoration: BoxDecoration(
        color: bg,
        border: Border.all(
          color: mentionsMe
              ? t.colorScheme.tertiary
              : (p.theirs == Colors.white && !mine)
                  ? t.colorScheme.outlineVariant
                  : Colors.transparent,
          width: mentionsMe ? 1.5 : 1,
        ),
        borderRadius: BorderRadius.only(
          topLeft: r,
          topRight: r,
          bottomLeft: mine ? r : const Radius.circular(4),
          bottomRight: mine ? const Radius.circular(4) : r,
        ),
      ),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (isGroup && !mine && showSender)
            Padding(
              padding: const EdgeInsets.only(bottom: 2),
              child: Text(app.nameOf(m.sender),
                  textDirection: contentDirection(app.nameOf(m.sender)),
                  style: t.textTheme.labelMedium
                      ?.copyWith(color: t.colorScheme.primary, fontWeight: FontWeight.w700)),
            ),
          if (m.replyTo != null) _Quote(quote: m.replyTo!, fg: fg, onTap: onQuoteTap),
          body,
          const SizedBox(height: 2),
          Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (m.urgent) ...[
                Icon(Icons.priority_high, size: 14, color: t.colorScheme.error),
                Text(context.l10n.urgentMarker, style: small?.copyWith(color: t.colorScheme.error)),
              ],
              if (m.expiresAt != null)
                Padding(
                  padding: const EdgeInsets.only(right: 4),
                  child: Tooltip(
                    message: context.l10n.disappearsAt(formatFull(m.expiresAt!)),
                    child: Icon(Icons.timer_outlined, size: 13, color: small?.color),
                  ),
                ),
              if (m.edited && !m.deleted) Text(context.l10n.editedMarker, style: small),
              Text(formatClock(m.sentAt), style: small),
              if (mine) ...[
                const SizedBox(width: 4),
                _StatusIcon(status: m.status, color: small?.color ?? fg),
              ],
            ],
          ),
        ],
      ),
    );

    final reactions = m.reactions.where((x) => x.by.isNotEmpty).toList();
    return Container(
      color: highlighted ? t.colorScheme.primary.withValues(alpha: 0.12) : null,
      padding: EdgeInsets.fromLTRB(12, showSender ? 6 : 2, 12, 2),
      child: Column(
        crossAxisAlignment: mine ? CrossAxisAlignment.end : CrossAxisAlignment.start,
        children: [
          Builder(
            builder: (context) => GestureDetector(
              onLongPressStart: (d) => _openMenu(context, d.globalPosition),
              onSecondaryTapUp: (d) => _openMenu(context, d.globalPosition),
              child: bubble,
            ),
          ),
          if (mine && m.status == MessageStatus.failed)
            TextButton.icon(
              style: TextButton.styleFrom(
                foregroundColor: t.colorScheme.error,
                visualDensity: VisualDensity.compact,
              ),
              icon: const Icon(Icons.refresh, size: 16),
              label: Text(context.l10n.notSentRetry),
              onPressed: () => onAction(m, 'retry'),
            ),
          if (reactions.isNotEmpty)
            Padding(
              padding: const EdgeInsets.only(top: 2),
              child: Wrap(
                spacing: 4,
                runSpacing: 4,
                children: [
                  for (final rx in reactions)
                    _ReactionChip(
                      reaction: rx,
                      mine: rx.by.contains(app.me),
                      names: rx.by.map(app.nameOf).join(', '),
                      onTap: () => onAction(m, 'react:${rx.emoji}'),
                    ),
                ],
              ),
            ),
        ],
      ),
    );
  }

  Future<void> _openMenu(BuildContext context, Offset at) async {
    final app = context.read<AppController>();
    final m = message;
    final mine = m.sender == app.me;
    final isText = m.body is TextBody && !m.deleted;
    final overlay = Overlay.of(context).context.findRenderObject() as RenderBox;
    final v = await showMenu<String>(
      context: context,
      position: RelativeRect.fromRect(at & const Size(1, 1), Offset.zero & overlay.size),
      items: [
        if (!m.deleted) const _ReactionBarEntry(),
        if (!m.deleted) PopupMenuItem(value: 'reply', child: Text(context.l10n.reply)),
        if (mine && isText) PopupMenuItem(value: 'edit', child: Text(context.l10n.edit)),
        if (m.edited && isText)
          PopupMenuItem(value: 'history', child: Text(context.l10n.editHistory)),
        if (isText) PopupMenuItem(value: 'copy', child: Text(context.l10n.copyText)),
        if (!m.deleted && (isText || m.body is AttachmentBody))
          const PopupMenuItem(value: 'forward', child: Text('Forward')),
        if (!m.deleted && mine && isGroup)
          const PopupMenuItem(value: 'receipts', child: Text('Delivery and read details')),
        if (!m.deleted && m.expiresAt == null && canPinMessages)
          const PopupMenuItem(value: 'toggle_message_pin', child: Text('Pin or unpin message')),
        if (!m.deleted)
          const PopupMenuItem(value: 'personal_reminder', child: Text('Remind me…')),
        PopupMenuItem(value: 'link', child: Text(context.l10n.copyMessageLink)),
        if (mine && m.status == MessageStatus.failed)
          PopupMenuItem(value: 'retry', child: Text(context.l10n.retry)),
        const PopupMenuDivider(),
        PopupMenuItem(value: 'delete_me', child: Text(context.l10n.deleteForMe)),
        if (mine && !m.deleted)
          PopupMenuItem(value: 'delete_all', child: Text(context.l10n.deleteForEveryone)),
      ],
    );
    if (v != null) onAction(m, v);
  }
}

class _ReactionBarEntry extends PopupMenuEntry<String> {
  const _ReactionBarEntry();

  @override
  double get height => 48;

  @override
  bool represents(String? value) => false;

  @override
  State<_ReactionBarEntry> createState() => _ReactionBarEntryState();
}

class _ReactionBarEntryState extends State<_ReactionBarEntry> {
  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 4),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          for (final e in quickReactions)
            InkWell(
              borderRadius: BorderRadius.circular(20),
              onTap: () => Navigator.pop(context, 'react:$e'),
              child: Padding(
                padding: const EdgeInsets.all(6),
                child: Text(e, style: const TextStyle(fontSize: 22)),
              ),
            ),
          IconButton(
            tooltip: context.l10n.moreReactions,
            icon: const Icon(Icons.add_reaction_outlined),
            onPressed: () => Navigator.pop(context, 'react_more'),
          ),
        ],
      ),
    );
  }
}

class _ReactionChip extends StatelessWidget {
  const _ReactionChip({
    required this.reaction,
    required this.mine,
    required this.names,
    required this.onTap,
  });

  final ReactionView reaction;
  final bool mine;
  final String names;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Tooltip(
      message: names,
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: onTap,
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
          decoration: BoxDecoration(
            color: mine ? t.colorScheme.primaryContainer : t.colorScheme.surfaceContainerHighest,
            borderRadius: BorderRadius.circular(12),
            border: Border.all(
                color: mine ? t.colorScheme.primary : Colors.transparent),
          ),
          child: Text('${reaction.emoji} ${reaction.by.length}'),
        ),
      ),
    );
  }
}

class _Quote extends StatelessWidget {
  const _Quote({required this.quote, required this.fg, required this.onTap});

  final QuotedView quote;
  final Color fg;
  final void Function(MessageId) onTap;

  @override
  Widget build(BuildContext context) {
    final app = context.read<AppController>();
    final t = Theme.of(context);
    final gone = quote.deleted || quote.unavailable;
    final placeholder = TextStyle(fontStyle: FontStyle.italic, color: fg.withValues(alpha: 0.7));
    return InkWell(
      // Nothing to jump to if we don't have the message.
      onTap: quote.unavailable ? null : () => onTap(quote.messageId),
      child: Container(
        margin: const EdgeInsets.only(bottom: 4),
        padding: const EdgeInsets.fromLTRB(8, 4, 8, 4),
        decoration: BoxDecoration(
          color: fg.withValues(alpha: 0.08),
          border: Border(left: BorderSide(color: t.colorScheme.primary, width: 3)),
          borderRadius: BorderRadius.circular(4),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            // The sender of an unavailable message is unknown (all zero).
            if (!quote.unavailable)
              Text(app.nameOf(quote.sender),
                  textDirection: contentDirection(app.nameOf(quote.sender)),
                  style: t.textTheme.labelSmall
                      ?.copyWith(color: fg, fontWeight: FontWeight.w700)),
            Text(
              quote.unavailable
                  ? context.l10n.messageUnavailable
                  : quote.deleted
                      ? context.l10n.previewDeleted
                      : quote.snippet,
              textDirection: gone ? null : contentDirection(quote.snippet),
              maxLines: 2,
              overflow: TextOverflow.ellipsis,
              style: t.textTheme.bodySmall
                      ?.copyWith(color: fg.withValues(alpha: 0.8))
                      .merge(gone ? placeholder : null) ??
                  (gone ? placeholder : null),
            ),
          ],
        ),
      ),
    );
  }
}

class _StatusIcon extends StatelessWidget {
  const _StatusIcon({required this.status, required this.color});

  final MessageStatus status;
  final Color color;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    final (icon, c) = switch (status) {
      MessageStatus.queued => (Icons.schedule, color),
      MessageStatus.sent => (Icons.check, color),
      MessageStatus.delivered => (Icons.done_all, color),
      MessageStatus.read => (Icons.done_all, Colors.lightBlueAccent.shade700),
      MessageStatus.failed => (Icons.error_outline, t.colorScheme.error),
    };
    return Tooltip(
      message: statusLabel(context.l10n, status),
      child: Icon(icon, size: 14, color: c, semanticLabel: statusLabel(context.l10n, status)),
    );
  }
}

class _LinkPreviewCard extends StatelessWidget {
  const _LinkPreviewCard({required this.preview, required this.fg, required this.onLink});
  final LinkPreviewView preview;
  final Color fg;
  final void Function(String url) onLink;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return InkWell(
      onTap: () => onLink(preview.url),
      child: Container(
        padding: const EdgeInsets.all(8),
        decoration: BoxDecoration(
          border: Border(left: BorderSide(color: t.colorScheme.primary, width: 3)),
          color: fg.withValues(alpha: 0.06),
          borderRadius: BorderRadius.circular(6),
        ),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            if (preview.siteName.isNotEmpty)
              Text(preview.siteName,
                  style: t.textTheme.labelSmall?.copyWith(color: fg.withValues(alpha: 0.7))),
            if (preview.title.isNotEmpty)
              Text(preview.title,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: t.textTheme.bodySmall?.copyWith(color: fg, fontWeight: FontWeight.w600)),
            if (preview.description.isNotEmpty)
              Text(preview.description,
                  maxLines: 2,
                  overflow: TextOverflow.ellipsis,
                  style: t.textTheme.bodySmall?.copyWith(color: fg.withValues(alpha: 0.8))),
          ],
        ),
      ),
    );
  }
}

class _SharedObjectMessage extends StatefulWidget {
  const _SharedObjectMessage({super.key, required this.message});

  final MessageView message;

  @override
  State<_SharedObjectMessage> createState() => _SharedObjectMessageState();
}

class _SharedObjectMessageState extends State<_SharedObjectMessage> {
  String? _json;
  SharedObjectView? _view;
  Timer? _timer;
  bool _reading = false;

  @override
  void initState() {
    super.initState();
    unawaited(_read());
    _timer = Timer.periodic(const Duration(seconds: 3), (_) => _read());
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  Future<void> _read() async {
    if (_reading) return;
    _reading = true;
    final core = context.read<AppController>().core;
    final message = widget.message;
    try {
      final json = await core.sharedObject(message.conv, message.id);
      if (mounted && json != _json) {
        final view = json == null ? null : decodeSharedObjectView(json);
        setState(() { _json = json; _view = view; });
      }
    } on Exception {
      if (mounted && _view != null) setState(() { _json = null; _view = null; });
    } finally {
      _reading = false;
    }
  }

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final view = _view;
    final message = widget.message;
    if (view == null) return const Text('Shared object unavailable');
    return SharedObjectCard(view: view, viewerId: app.me?.toString(),
      canClosePoll: message.sender == app.me,
      members: [for (final c in app.contacts) SharedObjectMember(id: c.accountId.toString(), displayName: c.displayName)],
      onEdit: (edit) async {
        await app.core.editSharedObject(message.conv, message.id, encodeSharedObjectEdit(edit));
        if (mounted) await _read();
      });
  }
}

class _ViewOncePhoto extends StatefulWidget {
  const _ViewOncePhoto({required this.message, required this.media, required this.mine});

  final MessageView message;
  final ViewOnceBody media;
  final bool mine;

  @override
  State<_ViewOncePhoto> createState() => _ViewOncePhotoState();
}

class _ViewOncePhotoState extends State<_ViewOncePhoto> {
  bool _opening = false;

  Future<void> _open() async {
    setState(() => _opening = true);
    final m = widget.message;
    final core = context.read<AppController>().core;
    try {
      await showDialog<void>(context: context, barrierDismissible: false,
          builder: (_) => _ViewOncePhotoDialog(open: () => core.openViewOnce(m.conv, m.id)));
    } finally {
      if (mounted) setState(() => _opening = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final media = widget.media;
    if (widget.mine) return const Text('View-once media sent');
    if (!media.available) return const Text('View-once media opened or unavailable');
    if (media.kind != AttachmentKind.image) return const Text('View-once video cannot be opened on this client');
    return TextButton.icon(onPressed: _opening ? null : _open,
        icon: const Icon(Icons.visibility_outlined), label: const Text('Open photo once'));
  }
}

class _ViewOncePhotoDialog extends StatefulWidget {
  const _ViewOncePhotoDialog({required this.open});

  final Future<OpenedViewOnce> Function() open;

  @override
  State<_ViewOncePhotoDialog> createState() => _ViewOncePhotoDialogState();
}

class _ViewOncePhotoDialogState extends State<_ViewOncePhotoDialog> {
  bool _loading = true;
  MemoryImage? _image;
  String? _error;

  @override
  void initState() {
    super.initState();
    unawaited(_open());
  }

  Future<void> _open() async {
    try {
      final photo = await widget.open();
      if (!mounted || photo.kind != AttachmentKind.image) {
        photo.data.fillRange(0, photo.data.length, 0);
        if (mounted) _error = 'This media is not a supported photo.';
        return;
      }
      _image = MemoryImage(photo.data);
    } on CoreError catch (e) {
      _error = e.message;
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  @override
  void dispose() {
    if (_image case final image?) {
      unawaited(image.evict());
      image.bytes.fillRange(0, image.bytes.length, 0);
    }
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return PopScope(canPop: !_loading, child: Dialog(
      child: Padding(padding: const EdgeInsets.all(12), child: Column(mainAxisSize: MainAxisSize.min,
          children: [
            if (_loading) const CircularProgressIndicator(),
            if (_image case final image?) Flexible(child: Image(image: image, fit: BoxFit.contain)),
            if (_error case final error?) Text(error),
            if (!_loading) TextButton(onPressed: () => Navigator.pop(context), child: Text(context.l10n.ok)),
          ])),
    ));
  }
}

class _AttachmentView extends StatefulWidget {
  const _AttachmentView({
    super.key,
    this.batchIndex,
    required this.conv,
    required this.messageId,
    required this.attachment,
    required this.fg,
  });
  final ConversationId conv;
  final MessageId messageId;
  final int? batchIndex;
  final AttachmentView attachment;
  final Color fg;

  @override
  State<_AttachmentView> createState() => _AttachmentViewState();
}

class _AttachmentViewState extends State<_AttachmentView> {
  bool _loading = false;
  Uint8List? _imageBytes;
  AudioPlayer? _player;
  bool _playing = false;
  @override
  void dispose() {
    _player?.dispose();
    super.dispose();
  }

  Future<Uint8List?> _download() async {
    setState(() => _loading = true);
    try {
      final core = context.read<AppController>().core;
      final index = widget.batchIndex;
      return index == null
          ? await core.downloadAttachment(widget.conv, widget.messageId)
          : await core.downloadBatchAttachment(widget.conv, widget.messageId, index);
    } on CoreError catch (e) {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text(e.message)));
      }
      return null;
    } finally {
      if (mounted) setState(() => _loading = false);
    }
  }

  Future<void> _openWebxdc() async {
    final conv = widget.conv;
    final id = widget.messageId;
    final bytes = await _download();
    if (bytes == null || !mounted || widget.conv != conv || widget.messageId != id) return;
    final core = context.read<AppController>().core;
    try {
      await showWebxdc(context, bytes: bytes, read: () => core.webxdcUpdates(conv, id),
          append: (payload) => core.appendWebxdcUpdate(conv, id, payload));
    } on Exception {
      if (mounted) {
        ScaffoldMessenger.of(context).showSnackBar(
          const SnackBar(content: Text('Could not open the webxdc package.')),
        );
      }
    }
  }

  Future<void> _saveAs() async {
    final att = widget.attachment;
    if (att.dangerous) {
      final ok = await showDialog<bool>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: const Text('Potentially executable file'),
          content: Text(
            '${att.fileName} has an executable or script file extension. '
            'Only save files from people you trust. m-s-ven will never run it automatically.',
          ),
          actions: [
            TextButton(onPressed: () => Navigator.pop(ctx, false), child: const Text('Cancel')),
            FilledButton(onPressed: () => Navigator.pop(ctx, true), child: const Text('Save anyway')),
          ],
        ),
      );
      if (ok != true || !mounted) return;
    }
    final bytes = await _download();
    if (bytes == null || !mounted) return;
    final loc = await getSaveLocation(suggestedName: att.fileName);
    if (loc == null) return;
    await File(loc.path).writeAsBytes(bytes);
    if (mounted) {
      ScaffoldMessenger.of(context).showSnackBar(SnackBar(content: Text('Saved ${att.fileName}')));
    }
  }

  Future<void> _toggleVoice() async {
    if (_playing) {
      await _player?.pause();
      if (mounted) setState(() => _playing = false);
      return;
    }
    final bytes = await _download();
    if (bytes == null || !mounted) return;
    try {
      final dir = await getTemporaryDirectory();
      final tmp = File('${dir.path}/voice_${widget.messageId.hex}.audio');
      await tmp.writeAsBytes(bytes);
      _player ??= AudioPlayer();
      await _player!.setFilePath(tmp.path);
      if (mounted) setState(() => _playing = true);
      await _player!.play();
      if (mounted) setState(() => _playing = false);
    } catch (_) {
      if (mounted) setState(() => _playing = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final att = widget.attachment;
    final t = Theme.of(context);
    final sizeLabel = att.size < 1024
        ? '${att.size} B'
        : att.size < 1024 * 1024
            ? '${(att.size / 1024).toStringAsFixed(1)} KB'
            : '${(att.size / (1024 * 1024)).toStringAsFixed(1)} MB';

    final webxdc = isWebxdcAttachment(att.fileName, att.mimeType);
    if (!webxdc && att.kind == AttachmentKind.image) {
      final preview = _imageBytes ?? att.thumbnail;
      return Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          if (preview != null && preview.isNotEmpty)
            ClipRRect(
              borderRadius: BorderRadius.circular(8),
              child: ConstrainedBox(
                constraints: const BoxConstraints(maxWidth: 260, maxHeight: 260),
                child: Image.memory(
                  preview,
                  fit: BoxFit.cover,
                  errorBuilder: (_, _, _) => const Icon(Icons.broken_image_outlined, size: 48),
                ),
              ),
            ),
          TextButton.icon(
            icon: _loading
                ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
                : const Icon(Icons.download, size: 16),
            label: Text(_imageBytes == null ? 'Load ($sizeLabel)' : 'Save'),
            onPressed: _loading
                ? null
                : () async {
                    if (_imageBytes == null) {
                      final b = await _download();
                      if (b != null && mounted) setState(() => _imageBytes = b);
                    } else {
                      await _saveAs();
                    }
                  },
          ),
          if (att.caption.isNotEmpty) Text(att.caption, style: t.textTheme.bodyMedium?.copyWith(color: widget.fg)),
        ],
      );
    }

    if (!webxdc && att.kind == AttachmentKind.voiceNote) {
      final secs = (att.durationMs / 1000).round();
      return Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          IconButton(
            icon: _loading
                ? const SizedBox(width: 18, height: 18, child: CircularProgressIndicator(strokeWidth: 2))
                : Icon(_playing ? Icons.pause_circle : Icons.play_circle, color: widget.fg),
            onPressed: _loading ? null : _toggleVoice,
          ),
          Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text('Voice note · ${secs}s',
                  style: t.textTheme.bodyMedium?.copyWith(color: widget.fg, fontWeight: FontWeight.w500)),
              Text(sizeLabel, style: t.textTheme.labelSmall?.copyWith(color: widget.fg.withValues(alpha: 0.7))),
            ],
          ),
        ],
      );
    }

    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      mainAxisSize: MainAxisSize.min,
      children: [
        Row(
          mainAxisSize: MainAxisSize.min,
          children: [
            Icon(
              att.kind == AttachmentKind.videoNote || att.kind == AttachmentKind.video
                  ? Icons.videocam_outlined
                  : Icons.insert_drive_file_outlined,
              color: widget.fg,
            ),
            const SizedBox(width: 8),
            Flexible(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(att.fileName,
                      overflow: TextOverflow.ellipsis,
                      style: t.textTheme.bodyMedium?.copyWith(color: widget.fg, fontWeight: FontWeight.w600)),
                  Text('${att.mimeType} · $sizeLabel',
                      style: t.textTheme.labelSmall?.copyWith(color: widget.fg.withValues(alpha: 0.75))),
                ],
              ),
            ),
            IconButton(
              tooltip: 'Download & save',
              icon: _loading
                  ? const SizedBox(width: 16, height: 16, child: CircularProgressIndicator(strokeWidth: 2))
                  : Icon(Icons.download, color: widget.fg),
              onPressed: _loading ? null : _saveAs,
            ),
          ],
        ),
        if (webxdc && widget.batchIndex == null && att.kind == AttachmentKind.file &&
            att.size >= 22 && att.size <= maxWebxdcPackageBytes)
          TextButton.icon(
            icon: const Icon(Icons.draw_outlined),
            label: const Text('Open webxdc'),
            onPressed: _loading ? null : _openWebxdc,
          ),
        if (att.dangerous)
          Text(
            'Warning: executable file — verify sender before saving.',
            style: t.textTheme.labelSmall?.copyWith(color: t.colorScheme.error),
          ),
        if (att.caption.isNotEmpty)
          Padding(
            padding: const EdgeInsets.only(top: 4),
            child: Text(att.caption, style: t.textTheme.bodyMedium?.copyWith(color: widget.fg)),
          ),
      ],
    );
  }
}
