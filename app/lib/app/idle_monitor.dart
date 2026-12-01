// OS-wide idle time for desktop presence (F020): seconds since the last
// keyboard/mouse input anywhere in the user's session.
//
// - Linux: the runner's `org.msven.msv/idle` channel (linux/runner/
//   idle_monitor.cc): org.freedesktop.ScreenSaver.GetSessionIdleTime, then
//   org.gnome.Mutter.IdleMonitor.GetIdletime over D-Bus, then the Wayland
//   ext-idle-notify-v1 protocol (KDE Plasma's Wayland session answers
//   NotSupported to the ScreenSaver call).
// - Windows: GetLastInputInfo (user32) via FFI.
// - macOS: CGEventSourceSecondsSinceLastEventType via FFI.
//
// Returns null when nothing works; the app then only sees input in its window.
import 'dart:ffi';
import 'dart:io';

import 'package:ffi/ffi.dart';
import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

import 'services.dart';

class NativeIdleMonitor implements IdleMonitor {
  NativeIdleMonitor();

  static const _channel = MethodChannel('org.msven.msv/idle');

  bool _unavailable = false;
  bool _logged = false;
  int? Function()? _ffi;

  @override
  Future<int?> idleSeconds() async {
    if (_unavailable) return null;
    try {
      final int? secs;
      if (Platform.isLinux) {
        secs = await _channel.invokeMethod<int>('idleSeconds');
      } else if (Platform.isWindows || Platform.isMacOS) {
        _ffi ??= Platform.isWindows ? _windowsIdle() : _macosIdle();
        secs = _ffi!();
      } else {
        secs = null;
      }
      if (!_logged) {
        _logged = true;
        debugPrint('idle: OS-wide idle time ${secs == null ? 'unavailable' : '${secs}s'}');
      }
      return secs;
    } on MissingPluginException {
      _unavailable = true;
      return null;
    } catch (e) {
      debugPrint('idle: $e');
      _unavailable = true;
      return null;
    }
  }
}

final class _LastInputInfo extends Struct {
  @Uint32()
  external int cbSize;
  @Uint32()
  external int dwTime;
}

int? Function() _windowsIdle() {
  final user32 = DynamicLibrary.open('user32.dll');
  final kernel32 = DynamicLibrary.open('kernel32.dll');
  final getLastInputInfo = user32.lookupFunction<Int32 Function(Pointer<_LastInputInfo>),
      int Function(Pointer<_LastInputInfo>)>('GetLastInputInfo');
  final getTickCount =
      kernel32.lookupFunction<Uint32 Function(), int Function()>('GetTickCount');
  return () {
    final info = calloc<_LastInputInfo>();
    try {
      info.ref.cbSize = sizeOf<_LastInputInfo>();
      if (getLastInputInfo(info) == 0) return null;
      // Both are 32-bit millisecond tick counts; wrap-around safe.
      final ms = (getTickCount() - info.ref.dwTime) & 0xFFFFFFFF;
      return ms ~/ 1000;
    } finally {
      calloc.free(info);
    }
  };
}

int? Function() _macosIdle() {
  final cg = DynamicLibrary.open(
      '/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics');
  final since = cg.lookupFunction<Double Function(Int32, Uint32), double Function(int, int)>(
      'CGEventSourceSecondsSinceLastEventType');
  const kCGEventSourceStateCombinedSessionState = 0;
  const kCGAnyInputEventType = 0xFFFFFFFF; // (CGEventType)~0
  return () {
    final s = since(kCGEventSourceStateCombinedSessionState, kCGAnyInputEventType);
    return s.isFinite && s >= 0 ? s.floor() : null;
  };
}
