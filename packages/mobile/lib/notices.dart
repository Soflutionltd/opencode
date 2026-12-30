import 'package:flutter/services.dart';

import 'mac.dart';
import 'words.dart';

/// The notifications the Mac has the relay send while the app is closed.
class Notices {
  Notices(this._mac, this._open, this._muted) {
    _channel.setMethodCallHandler((call) async {
      if (call.method == 'token') await _tell((call.arguments as Map).cast<String, Object?>());
      if (call.method == 'touched') await _touched();
    });
    _touched();
  }
  static const _channel = MethodChannel('arccode/notices');
  final Mac _mac;
  final void Function(String session) _open;
  final List<String> Function() _muted;
  Map<String, Object?>? _own;
  bool _asked = false;

  /// Asks the user once, as soon as the Mac can notify.
  Future<void> begin() async {
    if (_asked) return;
    _asked = true;
    await _channel.invokeMethod<bool>('begin');
  }

  Future<void> _touched() async {
    final session = await _channel.invokeMethod<String>('touched');
    if (session != null) _open(session);
  }

  Future<void> _tell(Map<String, Object?> own) async {
    _own = own;
    try {
      await _mac.ask('PUT', '/push', {...own, 'language': tr('en', 'fr'), 'muted': _muted()});
    } on Exception {
      // Told again at the next launch.
      _asked = false;
    }
  }

  /// Tells the Mac what the user wants to hear of now.
  Future<void> again() async {
    final own = _own;
    if (own != null) await _tell(own);
  }

  void close() => _channel.setMethodCallHandler(null);
}
