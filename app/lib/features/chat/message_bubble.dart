// One row in a chat: bubble, nudge, or system line.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/format.dart';
import '../../app/prefs.dart';
import '../../app/theme.dart';
import '../../core/core_api.dart';
import 'emoji_picker.dart';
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
  });

  final MessageView message;
  final bool isGroup;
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
      case TextBody() || UnsupportedBody():
        return _Bubble(
          message: m,
          isGroup: isGroup,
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
    required this.showSender,
    required this.highlighted,
    required this.onAction,
    required this.onQuoteTap,
    required this.onLink,
  });

  final MessageView message;
  final bool isGroup;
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
    } else {
      final tb = m.body as TextBody;
      body = MessageText(
        body: tb.body,
        markdown: tb.markdown,
        mentions: m.mentions,
        emoticons: emoticons,
        me: app.me,
        onLink: onLink,
        style: t.textTheme.bodyMedium?.copyWith(color: fg),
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
