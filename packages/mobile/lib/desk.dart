import 'dart:async';
import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';

import 'mac.dart';

/// What a conversation waits for.
class Waiting {
  Waiting(Json own)
    : permission = own['kind'] == 'permission',
      session = own['sessionID'] as String,
      text = own['text'] as String? ?? '';
  final bool permission;

  /// The conversation that asks, which may be a subagent of the one shown.
  final String session;
  final String text;
}

class Conversation {
  Conversation(Json own)
    : id = own['id'] as String,
      title = own['title'] as String? ?? '',
      project = own['projectID'] as String? ?? '',
      directory = own['directory'] as String? ?? '',
      updated = (own['updated'] as num? ?? 0).toInt(),
      idle = (own['idle'] as num?)?.toInt(),
      running = own['running'] == true,
      unread = own['unread'] == true,
      preview = (own['preview'] as Json?)?['text'] as String? ?? '',
      error = (own['preview'] as Json?)?['error'] as String?,
      waiting = [for (final item in own['waiting'] as List? ?? []) Waiting(item as Json)];
  final String id, title, project, directory, preview;
  final String? error;
  final int updated;
  final int? idle;
  final bool running, unread;
  final List<Waiting> waiting;
}

class Project {
  Project(Json own)
    : id = own['id'] as String,
      directory = own['canonical'] as String,
      name = own['name'] as String? ?? (own['canonical'] as String).split('/').last;
  final String id, directory, name;
}

enum Line { connecting, open, lost }

/// What the Mac has, kept up to date while the app is on the screen.
class Desk extends ChangeNotifier {
  Desk(this.mac, this.onForgotten);
  final Mac mac;
  final VoidCallback onForgotten;

  List<Conversation> conversations = [];
  List<Project> projects = [];
  bool loaded = false;
  Line line = Line.connecting;

  final _touched = StreamController<String>.broadcast();

  /// The conversations something happened in. An empty name stands for all of them.
  Stream<String> get touched => _touched.stream;

  StreamSubscription<Json>? _events;
  Timer? _again, _soon;
  int _failed = 0;
  bool _shown = false, _loading = false, _stale = false, _over = false;

  Conversation? conversation(String id) => conversations.where((own) => own.id == id).firstOrNull;
  Project? project(String id) => projects.where((own) => own.id == id).firstOrNull;

  void show() {
    if (_shown) return;
    _shown = true;
    _failed = 0;
    mac.again();
    _connect();
  }

  /// iOS cuts the connections of an app that is not on the screen.
  void hide() {
    _shown = false;
    _events?.cancel();
    _again?.cancel();
    _soon?.cancel();
    _soon = null;
  }

  void _connect() {
    _again?.cancel();
    _events?.cancel();
    if (!_shown || _over) return;
    _events = mac.follow().listen(_happened, onError: _lost, onDone: () => _lost(null));
  }

  void retry() {
    _failed = 0;
    if (line == Line.lost) line = Line.connecting;
    notifyListeners();
    _connect();
  }

  void _lost(Object? error) {
    if (error is Refused && error.forgotten) return onForgotten();
    if (!_shown || _over) return;
    _failed += 1;
    // The first cut is often a network that changes.
    if (_failed > 1 || !loaded) line = Line.lost;
    notifyListeners();
    _again?.cancel();
    _again = Timer(Duration(seconds: min(1 << min(_failed - 1, 4), 15)), _connect);
  }

  void _happened(Json event) {
    final kind = event['type'] as String? ?? '';
    if (kind == 'server.connected') {
      _failed = 0;
      line = Line.open;
      refresh();
      _touched.add('');
      return;
    }
    final said = event['data'];
    final sid = said is Json ? said['sessionID'] : null;
    if (sid is String) _touched.add(sid);
    if (kind.contains('.delta')) return;
    _soon ??= Timer(const Duration(milliseconds: 500), () {
      _soon = null;
      refresh();
    });
  }

  Future<void> refresh() async {
    if (_loading) {
      _stale = true;
      return;
    }
    _loading = true;
    try {
      final said = await mac.ask('GET', '/api/experimental/phone/home') as Json;
      final own = said['data'] as Json;
      conversations = [for (final item in own['sessions'] as List) Conversation(item as Json)];
      projects = [for (final item in own['projects'] as List) Project(item as Json)];
      loaded = true;
      mac.learn(own['relay'] as String?);
      if (!_over) notifyListeners();
    } on Refused catch (error) {
      if (error.forgotten) onForgotten();
    } on Unreachable {
      // The events say so too, and try again.
    } finally {
      _loading = false;
    }
    if (_stale && !_over) {
      _stale = false;
      await refresh();
    }
  }

  Future<List<Json>> messages(String sid) async {
    final said = await mac.ask('GET', '/api/session/$sid/message?order=desc&limit=80') as Json;
    return (said['data'] as List).cast<Json>().reversed.toList();
  }

  Future<List<Json>> asked(Waiting own) async {
    final kind = own.permission ? 'permission' : 'form';
    final said = await mac.ask('GET', '/api/session/${own.session}/$kind') as Json;
    return (said['data'] as List).cast<Json>();
  }

  Future<String> start(String directory, Json? model) async {
    final said = await mac.ask('POST', '/api/session', {
      'id': name('ses'),
      'location': {'directory': directory},
      'model': ?model,
    });
    return ((said as Json)['data'] as Json)['id'] as String;
  }

  Future<void> send(String sid, String id, String text, List<File> images) async {
    final files = <Json>[];
    for (final image in images) {
      final kind = image.path.toLowerCase().endsWith('.png') ? 'png' : 'jpeg';
      final bytes = base64Encode(await image.readAsBytes());
      files.add({'uri': 'data:image/$kind;base64,$bytes', 'name': image.path.split('/').last});
    }
    await mac.ask('POST', '/api/session/$sid/prompt', {
      'id': id,
      'text': text,
      if (files.isNotEmpty) 'files': files,
    });
  }

  Future<void> stop(String sid) => mac.ask('POST', '/api/session/$sid/interrupt', <String, dynamic>{});

  Future<void> seen(Conversation own) async {
    final idle = own.idle;
    if (!own.unread || idle == null) return;
    await mac.ask('POST', '/api/session/${own.id}/view', {'idle': idle});
  }

  Future<void> decide(Json request, String decision, [String? why]) => mac.ask(
    'POST',
    '/api/session/${request['sessionID']}/permission/${request['id']}/reply',
    {'decision': decision, 'message': ?why},
  );

  Future<void> answer(Json form, Json answer) =>
      mac.ask('POST', '/api/session/${form['sessionID']}/form/${form['id']}/reply', {'answer': answer});

  static final _random = Random.secure();

  /// A name for something new, so that sending it again does not make another one.
  static String name(String kind) {
    final parts = [for (var i = 0; i < 16; i++) _random.nextInt(256)];
    return '${kind}_${parts.map((own) => own.toRadixString(16).padLeft(2, '0')).join()}';
  }

  @override
  void dispose() {
    _over = true;
    hide();
    _touched.close();
    mac.close();
    super.dispose();
  }
}
