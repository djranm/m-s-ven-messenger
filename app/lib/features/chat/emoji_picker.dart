// A small built-in emoji picker (no extra dependency): common emoji by
// category plus the classic text emoticons.
import 'package:material_ui/material_ui.dart';

import '../../app/routing.dart';
import '../../l10n/l10n.dart';
import 'emoticons.dart';

const quickReactions = ['👍', '❤️', '😂', '😮', '😢', '🎉'];

/// Emoji per category; keys name the tab (see [_categoryLabel]).
const _categories = <String, String>{
  'smileys': '😀 😃 😄 😁 😆 😅 🤣 😂 🙂 🙃 😉 😊 😇 🥰 😍 🤩 😘 😗 😚 😋 😛 😜 🤪 😝 🤗 🤭 🤫 🤔 🤐 🤨 😐 😑 😶 😏 😒 🙄 😬 😌 😔 😪 🤤 😴 😷 🤒 🤕 🤢 🥵 🥶 😵 🤯 🤠 🥳 😎 🤓 🧐 😕 😟 🙁 😮 😯 😲 😳 🥺 😦 😧 😨 😰 😥 😢 😭 😱 😖 😣 😞 😓 😩 😫 🥱 😤 😡 😠 🤬 😈 💀 💩 🤡 👻 👽 🤖',
  'people': '👋 🤚 ✋ 🖖 👌 🤌 🤏 ✌️ 🤞 🤟 🤘 🤙 👈 👉 👆 👇 ☝️ 👍 👎 ✊ 👊 🤛 🤜 👏 🙌 👐 🤲 🤝 🙏 💪 🫶 👀 🧠 🫡 🤷 🤦 🙋 🙇 💃 🕺 👪 👶 🧒 👵 👴',
  'hearts': '❤️ 🧡 💛 💚 💙 💜 🖤 🤍 🤎 💔 ❣️ 💕 💞 💓 💗 💖 💘 💝 💋 💯 💢 💥 💫 💦 💨 🔥 ✨ ⭐ 🌟',
  'nature': '🐶 🐱 🐭 🐹 🐰 🦊 🐻 🐼 🐨 🐯 🦁 🐮 🐷 🐸 🐵 🐔 🐧 🐦 🦆 🦉 🐝 🦋 🐌 🐢 🐍 🐙 🐟 🐬 🐳 🌸 🌷 🌹 🌻 🌼 🌲 🌴 🍀 🍁 🌈 ☀️ 🌙 ⛄ 🍎 🍌 🍉 🍇 🍓 🍒 🍑 🥑 🍕 🍔 🍟 🌭 🌮 🍣 🍜 🍰 🎂 🍪 🍫 🍿 ☕ 🍵 🍺 🍷 🥂',
  'activities': '⚽ 🏀 🏈 🎾 🏐 🎱 🏓 🎯 🎮 🎲 🧩 🎨 🎬 🎤 🎧 🎵 🎶 🎸 🎹 🎁 🎈 🎉 🎊 🏆 🥇 🚗 🚲 ✈️ 🚀 🏠 🏖️ ⛺ 📱 💻 ⌨️ 📷 📚 ✏️ 📌 📎 🔒 🔑 🔔 💡 ⏰ 📅 ✅ ❌ ❓ ❗ ⚡',
};

/// Picks an emoji. Bottom sheet on phones, dialog on desktop.
Future<String?> showEmojiPicker(BuildContext context, {bool includeEmoticons = true}) {
  final picker = _EmojiPicker(includeEmoticons: includeEmoticons);
  if (DesktopScope.read(context)) {
    return showDialog<String>(
      context: context,
      builder: (_) => Dialog(
        child: SizedBox(width: 420, height: 420, child: picker),
      ),
    );
  }
  return showModalBottomSheet<String>(
    context: context,
    showDragHandle: true,
    builder: (_) => SizedBox(height: 360, child: picker),
  );
}

String _categoryLabel(AppLocalizations l, String key) => switch (key) {
      'smileys' => l.emojiSmileys,
      'people' => l.emojiPeople,
      'hearts' => l.emojiHearts,
      'nature' => l.emojiNature,
      _ => l.emojiActivities,
    };

class _EmojiPicker extends StatelessWidget {
  const _EmojiPicker({required this.includeEmoticons});

  final bool includeEmoticons;

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final tabs = [
      for (final k in _categories.keys) _categoryLabel(l, k),
      if (includeEmoticons) l.emojiClassic,
    ];
    return DefaultTabController(
      length: tabs.length,
      child: Column(
        children: [
          TabBar(
            isScrollable: true,
            tabAlignment: TabAlignment.start,
            tabs: [for (final t in tabs) Tab(text: t)],
          ),
          Expanded(
            child: TabBarView(children: [
              for (final c in _categories.values) _grid(context, c.split(' ')),
              if (includeEmoticons) _classic(context),
            ]),
          ),
        ],
      ),
    );
  }

  Widget _grid(BuildContext context, List<String> emoji) => GridView.extent(
        maxCrossAxisExtent: 48,
        padding: const EdgeInsets.all(8),
        children: [
          for (final e in emoji)
            InkWell(
              borderRadius: BorderRadius.circular(8),
              onTap: () => Navigator.pop(context, e),
              child: Center(child: Text(e, style: const TextStyle(fontSize: 26))),
            ),
        ],
      );

  Widget _classic(BuildContext context) {
    final seen = <String>{};
    final entries = classicEmoticons.entries.where((e) => seen.add(e.value)).toList();
    return GridView.extent(
      maxCrossAxisExtent: 96,
      childAspectRatio: 1.6,
      padding: const EdgeInsets.all(8),
      children: [
        for (final e in entries)
          InkWell(
            borderRadius: BorderRadius.circular(8),
            onTap: () => Navigator.pop(context, e.key),
            child: Column(mainAxisAlignment: MainAxisAlignment.center, children: [
              Text(e.value, style: const TextStyle(fontSize: 22)),
              Text(e.key, style: Theme.of(context).textTheme.bodySmall),
            ]),
          ),
      ],
    );
  }
}
