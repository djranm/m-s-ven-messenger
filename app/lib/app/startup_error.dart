// Shown instead of the app when the core can't be opened (no keystore, the
// native library didn't load, the database can't be decrypted).
import 'package:flutter/services.dart';
import 'package:material_ui/material_ui.dart';

class StartupErrorApp extends StatelessWidget {
  const StartupErrorApp({super.key, required this.title, required this.detail});

  final String title;
  final String detail;

  @override
  Widget build(BuildContext context) => MaterialApp(
        title: 'm-s-ven',
        debugShowCheckedModeBanner: false,
        home: Scaffold(
          body: Center(
            child: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 560),
              child: Padding(
                padding: const EdgeInsets.all(24),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    const Icon(Icons.error_outline, size: 40),
                    const SizedBox(height: 16),
                    Text(title, style: const TextStyle(fontSize: 20, fontWeight: FontWeight.w600)),
                    const SizedBox(height: 12),
                    SelectableText(detail),
                    const SizedBox(height: 24),
                    FilledButton(
                      onPressed: () => SystemNavigator.pop(),
                      child: const Text('Quit'),
                    ),
                  ],
                ),
              ),
            ),
          ),
        ),
      );
}
