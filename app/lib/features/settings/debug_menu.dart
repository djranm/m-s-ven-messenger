// Demo-mode controls for exploring the UI against FakeCore.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../core/core_api.dart';
import '../../core/fake_core.dart';
import '../../l10n/l10n.dart';

Future<void> showDebugMenu(BuildContext context) async {
  final app = context.read<AppController>();
  final core = app.core;
  if (core is! FakeCore) return;
  // Labels name FakeCore's demo buddies: demo data, deliberately not localised.
  final actions = <String, void Function()>{
    'Random event': core.simulateRandom,
    'Sam sends a message': () => core.simulateIncomingMessage(
        core.samDm, core.sam, 'hey, are you around? :) ||secret plans||'),
    'Sam is typing (5 s)': () => core.simulateTyping(core.samDm, core.sam, true),
    'Sam sends a nudge': () => core.simulateNudge(core.samDm, core.sam),
    'Mum sends an urgent message': () =>
        core.simulateIncomingMessage(core.mumDm, core.mum, 'Call me when you can!', urgent: true),
    'Grandpa mentions you in Family': () => core.simulateIncomingMessage(
        core.family, core.grandpa, '@${app.nameOf(core.me)} lunch is ready',
        mentions: [Mention(accountId: core.me, start: 0, length: app.nameOf(core.me).length + 1)]),
    'Sam goes offline': () => core.simulatePresence(core.sam, PresenceView.offline),
    'Sam comes online (active alert)': () => core.simulatePresence(
        core.sam, const PresenceView(overall: OverallPresence.active, device: DeviceKind.desktop)),
    'Mum goes idle on phone': () => core.simulatePresence(
        core.mum, const PresenceView(overall: OverallPresence.idle, device: DeviceKind.phone)),
    'New contact request': () =>
        core.simulateContactRequest('morgan${DateTime.now().second}@example.org', 'Morgan'),
    "Priya's safety number changes": () => core.simulateKeyChange(core.priya),
    'Finish pending device link': () => core.simulateLinkComplete(newDevice: false),
    'Sam\'s chat read on another device': () => core.simulateReadElsewhere(core.samDm),
    'Book club: inconsistent group change': () => core.simulateIntegrityWarning(core.bookClub),
    'This device gets removed': core.simulateDeviceRevoked,
    'Go offline': () => core.disconnect(),
    'Reconnect': () => core.connect(),
  };
  await showDialog<void>(
    context: context,
    builder: (ctx) => SimpleDialog(
      title: Text(ctx.l10n.simulateTitle),
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(24, 0, 24, 8),
          child: Text(ctx.l10n.simulateTip),
        ),
        for (final e in actions.entries)
          SimpleDialogOption(
            onPressed: () {
              Navigator.pop(ctx);
              e.value();
            },
            child: Text(e.key),
          ),
      ],
    ),
  );
}
