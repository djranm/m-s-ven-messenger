// Small shared widgets and dialog helpers.
import 'dart:typed_data';

import 'package:material_ui/material_ui.dart';

import '../core/core_api.dart';
import 'format.dart';
import 'theme.dart';
import '../l10n/l10n.dart';

/// Runs [action]; shows a SnackBar for [CoreError]s. Returns null on error.
Future<T?> guard<T>(BuildContext context, Future<T> Function() action,
    {String? success}) async {
  final messenger = ScaffoldMessenger.maybeOf(context);
  try {
    final r = await action();
    if (success != null) {
      messenger?.showSnackBar(SnackBar(content: Text(success)));
    }
    return r;
  } on CoreError catch (e) {
    messenger?.showSnackBar(SnackBar(content: Text(e.message)));
    return null;
  }
}

Future<String?> promptText(
  BuildContext context, {
  required String title,
  String? initial,
  String? label,
  String? hint,
  String? action,
  int? maxLength,
  int maxLines = 1,
  bool allowEmpty = false,
  TextInputType? keyboardType,
}) {
  final ctrl = TextEditingController(text: initial);
  return showDialog<String>(
    context: context,
    builder: (ctx) {
      void submit() {
        if (!allowEmpty && ctrl.text.trim().isEmpty) return;
        Navigator.pop(ctx, ctrl.text);
      }

      return AlertDialog(
        title: Text(title),
        content: TextField(
          controller: ctrl,
          autofocus: true,
          maxLength: maxLength,
          maxLines: maxLines,
          keyboardType: keyboardType,
          decoration: InputDecoration(labelText: label, hintText: hint),
          onSubmitted: maxLines == 1 ? (_) => submit() : null,
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: Text(ctx.l10n.cancel)),
          FilledButton(onPressed: submit, child: Text(action ?? ctx.l10n.save)),
        ],
      );
    },
  );
}

Future<bool> confirm(
  BuildContext context, {
  required String title,
  String? body,
  String? action,
  bool destructive = false,
}) async {
  final r = await showDialog<bool>(
    context: context,
    builder: (ctx) => AlertDialog(
      title: Text(title),
      content: body == null ? null : Text(body),
      actions: [
        TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(ctx.l10n.cancel)),
        FilledButton(
          style: destructive
              ? FilledButton.styleFrom(
                  backgroundColor: Theme.of(ctx).colorScheme.error,
                  foregroundColor: Theme.of(ctx).colorScheme.onError)
              : null,
          onPressed: () => Navigator.pop(ctx, true),
          child: Text(action ?? ctx.l10n.ok),
        ),
      ],
    ),
  );
  return r ?? false;
}

class Avatar extends StatelessWidget {
  const Avatar({
    super.key,
    required this.name,
    this.image,
    this.size = 40,
    this.presence,
    this.icon,
  });

  final String name;
  final Uint8List? image;
  final double size;
  final PresenceView? presence;
  final IconData? icon;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final hue = (name.hashCode % 360).abs().toDouble();
    final bg = HSLColor.fromAHSL(1, hue, 0.45, 0.55).toColor();
    final avatar = CircleAvatar(
      radius: size / 2,
      backgroundColor: image == null ? bg : scheme.surfaceContainerHighest,
      backgroundImage: image == null ? null : MemoryImage(image!),
      child: image != null
          ? null
          : icon != null
              ? Icon(icon, color: Colors.white, size: size * 0.55)
              : Text(
                  initials(name),
                  style: TextStyle(
                      color: Colors.white, fontSize: size * 0.38, fontWeight: FontWeight.w600),
                ),
    );
    if (presence == null) return avatar;
    return SizedBox(
      width: size,
      height: size,
      child: Stack(
        clipBehavior: Clip.none,
        children: [
          avatar,
          Positioned(
            right: -2,
            bottom: -2,
            child: PresenceDot(presence: presence!, size: size * 0.36),
          ),
        ],
      ),
    );
  }
}

/// Coloured status dot: green active, amber idle, red busy, grey offline.
class PresenceDot extends StatelessWidget {
  const PresenceDot({super.key, required this.presence, this.size = 12});

  final PresenceView presence;
  final double size;

  @override
  Widget build(BuildContext context) {
    final p = MsvPalette.of(context);
    final color = p.presence(presence);
    final offline = presence.overall == OverallPresence.offline;
    final icon = presence.busy && !offline
        ? Icons.remove
        : presence.overall == OverallPresence.idle
            ? Icons.schedule
            : null;
    return Semantics(
      label: presenceLabel(context.l10n, presence),
      child: Container(
        width: size,
        height: size,
        decoration: BoxDecoration(
          shape: BoxShape.circle,
          color: offline ? Theme.of(context).colorScheme.surface : color,
          border: Border.all(
            color: offline ? color : Theme.of(context).colorScheme.surface,
            width: size > 12 ? 2 : 1.5,
          ),
        ),
        child: icon == null
            ? null
            : Icon(icon, size: size * 0.7, color: Colors.white),
      ),
    );
  }
}

/// Small icon for a device kind.
IconData deviceIcon(DeviceKind? k) => switch (k) {
      DeviceKind.desktop => Icons.computer,
      DeviceKind.phone => Icons.smartphone,
      DeviceKind.bot => Icons.smart_toy_outlined,
      null => Icons.devices_other,
    };

class UnreadBadge extends StatelessWidget {
  const UnreadBadge({super.key, required this.count, this.muted = false});

  final int count;
  final bool muted;

  @override
  Widget build(BuildContext context) {
    if (count <= 0) return const SizedBox.shrink();
    final scheme = Theme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 1),
      constraints: const BoxConstraints(minWidth: 20),
      decoration: BoxDecoration(
        color: muted ? scheme.outline : scheme.primary,
        borderRadius: BorderRadius.circular(10),
      ),
      child: Text(
        count > 99 ? context.l10n.unreadOverflow : '$count',
        textAlign: TextAlign.center,
        style: TextStyle(color: scheme.onPrimary, fontSize: 12, fontWeight: FontWeight.w600),
      ),
    );
  }
}

class SectionHeader extends StatelessWidget {
  const SectionHeader(this.text, {super.key, this.trailing});

  final String text;
  final Widget? trailing;

  @override
  Widget build(BuildContext context) {
    final t = Theme.of(context);
    return Padding(
      padding: const EdgeInsets.fromLTRB(16, 16, 8, 4),
      child: Row(
        children: [
          Expanded(
            child: Text(text,
                style: t.textTheme.labelLarge?.copyWith(color: t.colorScheme.primary)),
          ),
          ?trailing,
        ],
      ),
    );
  }
}

/// Wraps a page body so it doesn't get absurdly wide on desktop.
class Constrained extends StatelessWidget {
  const Constrained({super.key, required this.child, this.maxWidth = 640});

  final Widget child;
  final double maxWidth;

  @override
  Widget build(BuildContext context) => Align(
        alignment: Alignment.topCenter,
        child: ConstrainedBox(
          constraints: BoxConstraints(maxWidth: maxWidth),
          child: child,
        ),
      );
}
