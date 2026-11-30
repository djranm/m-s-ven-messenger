// Generates the bundled sound effects and tray icons.
//
//   dart tool/gen_assets.dart        (run from app/; plain `dart`, no packages)
//
// Everything is synthesised from scratch by this script (no third-party
// samples or artwork), so the outputs carry the project's licence
// (AGPL-3.0) and can additionally be treated as CC0.
import 'dart:io';
import 'dart:math' as math;
import 'dart:typed_data';

const _rate = 22050;

void main() {
  Directory('assets/sounds').createSync(recursive: true);
  Directory('assets/tray').createSync(recursive: true);

  // Sign-in alert: a bright rising two-note chime.
  _writeWav('assets/sounds/sign_in.wav', [
    ..._tone(659.25, 0.16, gain: 0.45),
    ..._tone(880.0, 0.38, gain: 0.45),
  ]);
  // New message: a short "bloop" (falling pitch glide).
  _writeWav('assets/sounds/message.wav', _glide(1046.5, 523.25, 0.18, gain: 0.5));
  // Nudge: a low buzzing rumble with tremolo.
  _writeWav('assets/sounds/nudge.wav', _buzz(0.55));

  const colors = {
    'active': [0x2E, 0xB8, 0x4B],
    'idle': [0xF2, 0xA9, 0x1C],
    'busy': [0xD9, 0x3B, 0x3B],
    'offline': [0x8A, 0x8F, 0x98],
  };
  for (final e in colors.entries) {
    final png = _buddyPng(32, e.value);
    File('assets/tray/${e.key}.png').writeAsBytesSync(png);
    File('assets/tray/${e.key}.ico').writeAsBytesSync(_ico(png, 32));
  }
  // Also used as the Windows runner icon source if desired.
  stdout.writeln('assets generated');
}

List<double> _tone(double freq, double secs, {double gain = 0.5}) {
  final n = (secs * _rate).round();
  return List.generate(n, (i) {
    final t = i / _rate;
    final env = math.min(1.0, i / 200) * math.exp(-4.0 * t / secs);
    return gain *
        env *
        (math.sin(2 * math.pi * freq * t) + 0.3 * math.sin(4 * math.pi * freq * t)) /
        1.3;
  });
}

List<double> _glide(double f0, double f1, double secs, {double gain = 0.5}) {
  final n = (secs * _rate).round();
  var phase = 0.0;
  return List.generate(n, (i) {
    final p = i / n;
    final f = f0 + (f1 - f0) * p;
    phase += 2 * math.pi * f / _rate;
    final env = math.min(1.0, i / 100) * (1 - p);
    return gain * env * math.sin(phase);
  });
}

List<double> _buzz(double secs) {
  final n = (secs * _rate).round();
  return List.generate(n, (i) {
    final t = i / _rate;
    final trem = 0.5 + 0.5 * math.sin(2 * math.pi * 18 * t);
    final env = math.min(1.0, i / 300) * math.min(1.0, (n - i) / 1500);
    final saw = 2 * ((t * 110) % 1.0) - 1;
    return 0.35 * env * trem * (0.6 * saw + 0.4 * math.sin(2 * math.pi * 55 * t));
  });
}

void _writeWav(String path, List<double> samples) {
  final data = ByteData(44 + samples.length * 2);
  void str(int off, String s) {
    for (var i = 0; i < s.length; i++) {
      data.setUint8(off + i, s.codeUnitAt(i));
    }
  }

  str(0, 'RIFF');
  data.setUint32(4, 36 + samples.length * 2, Endian.little);
  str(8, 'WAVE');
  str(12, 'fmt ');
  data.setUint32(16, 16, Endian.little);
  data.setUint16(20, 1, Endian.little); // PCM
  data.setUint16(22, 1, Endian.little); // mono
  data.setUint32(24, _rate, Endian.little);
  data.setUint32(28, _rate * 2, Endian.little);
  data.setUint16(32, 2, Endian.little);
  data.setUint16(34, 16, Endian.little);
  str(36, 'data');
  data.setUint32(40, samples.length * 2, Endian.little);
  for (var i = 0; i < samples.length; i++) {
    final v = (samples[i].clamp(-1.0, 1.0) * 32767).round();
    data.setInt16(44 + i * 2, v, Endian.little);
  }
  File(path).writeAsBytesSync(data.buffer.asUint8List());
}

/// A round "buddy" glyph: head + shoulders in [rgb] with a dark outline.
Uint8List _buddyPng(int size, List<int> rgb) {
  final px = Uint8List(size * size * 4);
  double cover(double x, double y) {
    final s = size.toDouble();
    final hx = s / 2, hy = s * 0.34, hr = s * 0.2;
    final bx = s / 2, by = s * 0.95, br = s * 0.4;
    final dHead = math.sqrt(math.pow(x - hx, 2) + math.pow(y - hy, 2)) - hr;
    final dBody = math.sqrt(math.pow(x - bx, 2) + math.pow(y - by, 2)) - br;
    return math.min(dHead, dBody);
  }

  for (var y = 0; y < size; y++) {
    for (var x = 0; x < size; x++) {
      final d = cover(x + 0.5, y + 0.5);
      final o = (y * size + x) * 4;
      if (d < -1.5) {
        px[o] = rgb[0];
        px[o + 1] = rgb[1];
        px[o + 2] = rgb[2];
        px[o + 3] = 255;
      } else if (d < 0.5) {
        px[o] = rgb[0] ~/ 2;
        px[o + 1] = rgb[1] ~/ 2;
        px[o + 2] = rgb[2] ~/ 2;
        px[o + 3] = d < -0.5 ? 255 : 160;
      }
    }
  }
  return _png(size, size, px);
}

Uint8List _png(int w, int h, Uint8List rgba) {
  final raw = BytesBuilder();
  for (var y = 0; y < h; y++) {
    raw.addByte(0);
    raw.add(rgba.sublist(y * w * 4, (y + 1) * w * 4));
  }
  final out = BytesBuilder()
    ..add([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]);
  void chunk(String type, List<int> body) {
    final len = ByteData(4)..setUint32(0, body.length);
    out.add(len.buffer.asUint8List());
    final tb = type.codeUnits;
    out.add(tb);
    out.add(body);
    final crc = ByteData(4)..setUint32(0, _crc32([...tb, ...body]));
    out.add(crc.buffer.asUint8List());
  }

  final ihdr = ByteData(13)
    ..setUint32(0, w)
    ..setUint32(4, h)
    ..setUint8(8, 8)
    ..setUint8(9, 6);
  chunk('IHDR', ihdr.buffer.asUint8List());
  chunk('IDAT', ZLibEncoder().convert(raw.toBytes()));
  chunk('IEND', const []);
  return out.toBytes();
}

Uint8List _ico(Uint8List png, int size) {
  final b = ByteData(22);
  b.setUint16(2, 1, Endian.little); // type: icon
  b.setUint16(4, 1, Endian.little); // count
  b.setUint8(6, size);
  b.setUint8(7, size);
  b.setUint16(10, 1, Endian.little); // planes
  b.setUint16(12, 32, Endian.little); // bpp
  b.setUint32(14, png.length, Endian.little);
  b.setUint32(18, 22, Endian.little);
  return (BytesBuilder()
        ..add(b.buffer.asUint8List())
        ..add(png))
      .toBytes();
}

int _crc32(List<int> bytes) {
  var c = 0xFFFFFFFF;
  for (final b in bytes) {
    c ^= b;
    for (var k = 0; k < 8; k++) {
      c = (c & 1) != 0 ? 0xEDB88320 ^ (c >> 1) : c >> 1;
    }
  }
  return c ^ 0xFFFFFFFF;
}
