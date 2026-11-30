// Settings: profile, account, privacy, alerts, appearance, desktop, about.
import 'package:material_ui/material_ui.dart';
import 'package:provider/provider.dart';

import '../../app/app_controller.dart';
import '../../app/prefs.dart';
import '../../app/routing.dart';
import '../../app/services.dart';
import '../../app/theme.dart';
import '../../app/widgets.dart';
import '../../core/core_api.dart';
import '../../core/fake_core.dart';
import '../buddy_list/add_contact.dart';
import '../buddy_list/my_status.dart';
import '../devices/devices_screen.dart';
import 'debug_menu.dart';

class SettingsScreen extends StatelessWidget {
  const SettingsScreen({super.key, this.embedded = false});

  /// True when shown as a phone tab (no back button).
  final bool embedded;

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final prefs = context.watch<UiPrefs>();
    final s = app.settings;
    void set(Settings n) => guard(context, () => app.updateSettings(n));

    return Scaffold(
      appBar: AppBar(title: const Text('Settings'), automaticallyImplyLeading: !embedded),
      body: Constrained(
        child: ListView(
          children: [
            ListTile(
              leading: Avatar(
                  name: app.profile.displayName, image: app.profile.avatar, size: 44),
              title: Text(app.profile.displayName),
              subtitle: Text(app.account?.email ?? ''),
              trailing: const Icon(Icons.edit_outlined),
              onTap: () => showEditProfile(context),
            ),
            ListTile(
              leading: const Icon(Icons.chat_outlined),
              title: const Text('Personal message'),
              subtitle: Text(app.profile.personalMessage.isEmpty
                  ? 'Not set'
                  : app.profile.personalMessage),
              onTap: () => editPersonalMessage(context),
            ),
            ListTile(
              leading: const Icon(Icons.do_not_disturb_on_outlined),
              title: const Text('Away message'),
              subtitle: Text(
                  app.profile.awayMessage.isEmpty ? 'Not set' : app.profile.awayMessage),
              onTap: () => editAwayMessage(context),
            ),
            SwitchListTile(
              secondary: const Icon(Icons.remove_circle_outline),
              title: const Text('Busy'),
              subtitle: const Text('Silences alerts; contacts see you as Busy'),
              value: app.busy,
              onChanged: (v) => guard(context, () => app.setBusy(v)),
            ),

            const SectionHeader('Account'),
            ListTile(
              leading: const Icon(Icons.alternate_email),
              title: const Text('Email'),
              subtitle: Text(app.account?.email ?? ''),
              trailing: const Text('Change'),
              onTap: () => _changeEmail(context, app),
            ),
            ListTile(
              leading: const Icon(Icons.devices),
              title: const Text('Devices'),
              subtitle: const Text('Link or remove devices'),
              onTap: () => AppNav.push(context, const DevicesScreen(), name: '/devices'),
            ),
            ListTile(
              leading: const Icon(Icons.link),
              title: const Text('Create an invite link'),
              subtitle: const Text('Invite a friend to your server and your buddy list'),
              onTap: () async {
                final link = await guard(context, () => app.core.createInvite());
                if (link != null && context.mounted) await showInviteLink(context, link);
              },
            ),

            const SectionHeader('Privacy'),
            SwitchListTile(
              key: const ValueKey('set-read-receipts'),
              title: const Text('Read receipts'),
              subtitle: const Text("If off, you won't see others' either"),
              value: s.readReceipts,
              onChanged: (v) => set(s.copyWith(readReceipts: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-typing'),
              title: const Text('Typing indicators'),
              subtitle: const Text("If off, you won't see others' either"),
              value: s.typingIndicators,
              onChanged: (v) => set(s.copyWith(typingIndicators: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-discoverable'),
              title: const Text('Discoverable by email'),
              subtitle: const Text('People who know your email can send you a contact request'),
              value: s.discoverable,
              onChanged: (v) => set(s.copyWith(discoverable: v)),
            ),
            ListTile(
              title: const Text('Urgent messages allowed from'),
              subtitle: Text(_urgentSummary(app)),
              trailing: const Icon(Icons.chevron_right),
              onTap: () =>
                  AppNav.push(context, const UrgentAllowlistScreen(), name: '/settings/urgent'),
            ),

            const SectionHeader('Alerts'),
            SwitchListTile(
              key: const ValueKey('set-nudges'),
              title: const Text('Accept nudges'),
              subtitle: const Text('Shakes the window and plays a buzz'),
              value: s.nudges,
              onChanged: (v) => set(s.copyWith(nudges: v)),
            ),
            SwitchListTile(
              key: const ValueKey('set-sounds'),
              title: const Text('Sounds'),
              subtitle: const Text('Sign-in alert, new message and nudge'),
              value: s.sounds,
              onChanged: (v) => set(s.copyWith(sounds: v)),
            ),
            if (s.sounds)
              Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Wrap(spacing: 8, children: [
                  for (final k in SoundKind.values)
                    ActionChip(
                      avatar: const Icon(Icons.play_arrow, size: 18),
                      label: Text(switch (k) {
                        SoundKind.signIn => 'Sign-in',
                        SoundKind.message => 'Message',
                        SoundKind.nudge => 'Nudge',
                      }),
                      onPressed: () => app.services.sound.play(k),
                    ),
                ]),
              ),

            const SectionHeader('Appearance'),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16, vertical: 8),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text('Theme'),
                  const SizedBox(height: 8),
                  SegmentedButton<ThemeMode>(
                    segments: const [
                      ButtonSegment(value: ThemeMode.system, label: Text('System')),
                      ButtonSegment(value: ThemeMode.light, label: Text('Light')),
                      ButtonSegment(value: ThemeMode.dark, label: Text('Dark')),
                    ],
                    selected: {prefs.themeMode},
                    onSelectionChanged: (v) => prefs.update(themeMode: v.first),
                  ),
                  const SizedBox(height: 16),
                  const Text('Skin'),
                  const SizedBox(height: 8),
                  SegmentedButton<Skin>(
                    segments: [
                      for (final k in Skin.values) ButtonSegment(value: k, label: Text(k.label)),
                    ],
                    selected: {prefs.skin},
                    onSelectionChanged: (v) => prefs.update(skin: v.first),
                  ),
                ],
              ),
            ),
            SwitchListTile(
              title: const Text('Show text emoticons as emoji'),
              subtitle: const Text(':) becomes 🙂, (y) becomes 👍'),
              value: prefs.emoticons,
              onChanged: (v) => prefs.update(emoticons: v),
            ),
            SwitchListTile(
              title: const Text('Enter sends'),
              subtitle: const Text('Shift+Enter for a new line'),
              value: prefs.enterSends,
              onChanged: (v) => prefs.update(enterSends: v),
            ),
            const ListTile(
              dense: true,
              leading: Icon(Icons.accessibility_new),
              title: Text('Text size and reduced motion follow your system settings'),
            ),

            if (app.hasTray) ...[
              const SectionHeader('Desktop'),
              SwitchListTile(
                title: const Text('Keep running in the tray when closed'),
                value: prefs.closeToTray,
                onChanged: (v) => prefs.update(closeToTray: v),
              ),
            ],

            const SectionHeader('About'),
            const ListTile(
              title: Text('m-s-ven 0.1.0'),
              subtitle: Text('GNU AGPL-3.0. Sounds and tray icons are generated by '
                  'tool/gen_assets.dart (no third-party assets).'),
            ),
            if (app.core is FakeCore)
              ListTile(
                leading: const Icon(Icons.science_outlined),
                title: const Text('Demo mode: simulate events'),
                subtitle: const Text('Running against the in-memory fake core'),
                onTap: () => showDebugMenu(context),
              ),
            const SizedBox(height: 24),
          ],
        ),
      ),
    );
  }

  String _urgentSummary(AppController app) {
    final n = app.accepted.where((c) => c.urgentAllowed).length;
    return n == 0 ? 'Nobody' : n == 1 ? '1 contact' : '$n contacts';
  }

  Future<void> _changeEmail(BuildContext context, AppController app) async {
    final r = await showDialog<(String, String)>(
      context: context,
      builder: (_) => const _ChangeEmailDialog(),
    );
    if (r != null && context.mounted) {
      await guard(context, () => app.changeEmail(r.$1.trim(), r.$2), success: 'Email changed');
    }
  }
}

class _ChangeEmailDialog extends StatefulWidget {
  const _ChangeEmailDialog();

  @override
  State<_ChangeEmailDialog> createState() => _ChangeEmailDialogState();
}

class _ChangeEmailDialogState extends State<_ChangeEmailDialog> {
  final _email = TextEditingController();
  final _password = TextEditingController();

  @override
  void dispose() {
    _email.dispose();
    _password.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return AlertDialog(
      title: const Text('Change email'),
      content: Column(mainAxisSize: MainAxisSize.min, children: [
        TextField(
          controller: _email,
          autofocus: true,
          keyboardType: TextInputType.emailAddress,
          decoration: const InputDecoration(labelText: 'New email'),
        ),
        TextField(
          controller: _password,
          obscureText: true,
          decoration: const InputDecoration(labelText: 'Current password'),
        ),
      ]),
      actions: [
        TextButton(onPressed: () => Navigator.pop(context), child: const Text('Cancel')),
        FilledButton(
          onPressed: () => Navigator.pop(context, (_email.text, _password.text)),
          child: const Text('Change'),
        ),
      ],
    );
  }
}

class UrgentAllowlistScreen extends StatelessWidget {
  const UrgentAllowlistScreen({super.key});

  @override
  Widget build(BuildContext context) {
    final app = context.watch<AppController>();
    final contacts = app.accepted..sort((a, b) => a.displayName.compareTo(b.displayName));
    return Scaffold(
      appBar: AppBar(title: const Text('Urgent messages')),
      body: Constrained(
        child: ListView(
          children: [
            const Padding(
              padding: EdgeInsets.all(16),
              child: Text('Messages these people mark as urgent alert you even while you '
                  'are Busy or have muted the chat.'),
            ),
            for (final c in contacts)
              SwitchListTile(
                secondary: Avatar(name: c.displayName, image: c.profile?.avatar),
                title: Text(c.displayName),
                value: c.urgentAllowed,
                onChanged: (v) => guard(context, () => app.core.allowUrgent(c.accountId, v)),
              ),
          ],
        ),
      ),
    );
  }
}
