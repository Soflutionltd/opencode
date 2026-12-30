import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

/// Reads replies aloud, and hands a text to another app.
class Voice {
  Voice._();
  static const _channel = MethodChannel('arccode/voice');

  /// What is being read.
  static final reading = ValueNotifier<String?>(null);

  /// How fast, 1 being the usual.
  static double rate = 1;

  static Future<void> toggle(String id, String text) async {
    if (reading.value == id) return hush();
    // Ends the one before, which says so by itself.
    await hush();
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'ended') reading.value = null;
    });
    await _channel.invokeMethod<void>('say', {'text': plain(text), 'rate': rate});
    reading.value = id;
  }

  static Future<void> hush() async {
    if (reading.value == null) return;
    reading.value = null;
    await _channel.invokeMethod<void>('hush');
  }

  static Future<void> share(String text) => _channel.invokeMethod<void>('share', text);

  /// The words without the marks of Markdown, nor the code, which nobody wants to hear.
  static String plain(String text) => text
      .replaceAll(RegExp(r'```.*?(```|$)', dotAll: true), '')
      .replaceAll(RegExp(r'^[ \t]*\|[ \t:|-]+\|[ \t]*$', multiLine: true), '')
      .replaceAllMapped(RegExp(r'\[([^\]]+)\]\([^)]*\)'), (own) => own[1]!)
      .replaceAll(RegExp(r'^[ \t]*(#+|>|[-*])[ \t]+', multiLine: true), '')
      .replaceAll('|', ', ')
      .replaceAll(RegExp(r'\*\*|`'), '')
      .trim();
}
