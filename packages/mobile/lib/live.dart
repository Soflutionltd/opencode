import 'dart:async';

import 'package:flutter/services.dart';

import 'desk.dart';
import 'mac.dart';

/// The lock screen follows what the phone asked an agent. The title stays on the phone. The Mac
/// seals the rest with a key made here, so that neither the relay nor Apple can read it.
class Lock {
  Lock(this._mac) {
    _channel.setMethodCallHandler((call) async {
      if (call.method != 'token') return;
      final args = Map<String, Object?>.from(call.arguments as Map);
      if (args.remove('computer') == _computer) await _tell(args);
    });
  }
  static const _channel = MethodChannel('arccode/live');
  final Mac _mac;
  String get _computer => (_mac as RealMac).address.key;
  bool _resumed = false;
  void reconnected() => _resumed = false;

  Future<void> resume() async {
    if (!_mac.notifies) return;
    final sessions = await _channel.invokeListMethod<String>('resume', _computer);
    _followed.addAll(sessions ?? const []);
    _resumed = true;
  }

  final _followed = <String>{};

  Future<void> start(String session, String title, String project) async {
    if (!_mac.notifies || !_followed.add(session)) return;
    final shown = await _channel.invokeMethod<bool>('start', {
      'session': session,
      'computer': _computer,
      'title': title,
      'project': project,
    });
    // The user can turn them off for this app in the settings of the iPhone.
    if (shown != true) _followed.remove(session);
  }

  /// While the app is open it knows first, and what is done was seen here.
  Future<void> update(List<Conversation> all) async {
    if (!_mac.notifies) return;
    if (!_resumed) await resume();
    for (final session in {..._followed}) {
      final own = all.where((own) => own.id == session).firstOrNull;
      if (own != null && (own.running || own.waiting.isNotEmpty)) continue;
      _followed.remove(session);
      await _channel.invokeMethod<void>('end', session);
      await _tell({'session': session});
    }
  }

  Future<void> clear() async {
    _followed.clear();
    _channel.setMethodCallHandler(null);
    await _channel.invokeMethod<void>('clear');
  }

  Future<void> _tell(Map<String, Object?> own) async {
    try {
      await _mac.ask('PUT', '/live', own);
    } on Exception {
      // The Mac may have an older ArcCode. The lock screen then says it has no news.
    }
  }
}
