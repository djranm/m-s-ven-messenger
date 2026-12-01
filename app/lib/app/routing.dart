// Navigation: desktop opens conversations as tabs in the one window; phones
// push routes.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../core/core_api.dart';
import '../features/chat/chat_view.dart';
import '../l10n/l10n.dart';
import 'app_controller.dart';
import 'widgets.dart';

/// Width at which the layout switches to the desktop shell (sidebar + tabs).
const double kDesktopBreakpoint = 840;

/// Sits above the Navigator and says whether the desktop (sidebar + tabs)
/// layout is in use, so every route opens chats the same way.
class DesktopScope extends InheritedWidget {
  const DesktopScope({super.key, required this.wide, required super.child});

  final bool wide;

  static bool of(BuildContext context) =>
      context.dependOnInheritedWidgetOfExactType<DesktopScope>()?.wide ?? false;

  /// Non-subscribing lookup for callbacks.
  static bool read(BuildContext context) =>
      context.getInheritedWidgetOfExactType<DesktopScope>()?.wide ?? false;

  @override
  bool updateShouldNotify(DesktopScope oldWidget) => oldWidget.wide != wide;
}

abstract final class AppNav {
  static Future<void> openChat(BuildContext context, ConversationId conv,
      {MessageId? at}) async {
    final app = context.read<AppController>();
    if (at != null) await app.chat(conv).jumpToMessage(at);
    if (!context.mounted) return;
    if (DesktopScope.read(context)) {
      // Close any pushed page (settings, search…) so the tab is visible.
      Navigator.of(context).popUntil((r) => r.isFirst);
      app.tabs.show(conv);
      return;
    }
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        settings: RouteSettings(name: '/chat/${conv.hex}'),
        builder: (_) => ChatPage(conv: conv),
      ),
    );
  }

  static Future<void> openDm(BuildContext context, AccountId account) async {
    final app = context.read<AppController>();
    final conv = await guard(context, () => app.core.dmWith(account));
    if (conv == null || !context.mounted) return;
    if (app.conversation(conv) == null) await app.refreshConversations();
    if (!context.mounted) return;
    await openChat(context, conv);
  }

  static Future<bool> openPermalink(BuildContext context, String url) async {
    final app = context.read<AppController>();
    final r = await app.core.resolvePermalink(url);
    if (!context.mounted) return false;
    if (r == null) {
      ScaffoldMessenger.of(context).showSnackBar(
          SnackBar(content: Text(context.l10n.routingMessageUnavailable)));
      return false;
    }
    await openChat(context, r.$1, at: r.$2);
    return true;
  }

  static Future<T?> push<T>(BuildContext context, Widget page, {String? name}) =>
      Navigator.of(context).push<T>(MaterialPageRoute<T>(
        settings: RouteSettings(name: name),
        builder: (_) => page,
      ));
}
