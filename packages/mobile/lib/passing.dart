import 'dart:async';

import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:material_ui/material_ui.dart';

import 'chat.dart';
import 'desk.dart';
import 'look.dart';
import 'new.dart';
import 'words.dart';

/// A chat for a passing question. It is erased when the page closes.
class PassingPage extends StatefulWidget {
  const PassingPage({super.key, required this.desk});
  final Desk desk;
  @override
  State<PassingPage> createState() => _PassingPageState();
}

class _PassingPageState extends State<PassingPage> {
  late final _start = Beginning(widget.desk, chat: true, passing: true);
  String? _id;

  @override
  void dispose() {
    final id = _id;
    if (id != null) unawaited(widget.desk.forget(id));
    _start.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final id = _id;
    if (id != null) return ChatPage(desk: widget.desk, id: id, passing: true);
    final look = Look.of(context);
    return Scaffold(
      body: SafeArea(
        minimum: const EdgeInsets.only(bottom: 12),
        child: Column(
          children: [
            Head(unkept(), closes: true),
            Expanded(
              child: Center(
                child: SingleChildScrollView(
                  padding: const EdgeInsets.symmetric(horizontal: 36),
                  child: Column(
                    children: [
                      Icon(CupertinoIcons.eye_slash, size: 34, color: look.soft),
                      const SizedBox(height: 16),
                      Text(
                        tr('A passing question?', 'Une question de passage ?'),
                        textAlign: TextAlign.center,
                        style: const TextStyle(
                          fontSize: 26,
                          height: 1.25,
                          letterSpacing: -.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 10),
                      Text(
                        tr(
                          'This chat appears nowhere and is not used for memory. It is erased from your Mac when you close it. The maker of the model still receives your messages.',
                          'Ce chat n’apparaît nulle part et ne sert pas à la mémoire. Il est effacé de votre Mac quand vous le fermez. L’éditeur du modèle reçoit quand même vos messages.',
                        ),
                        textAlign: TextAlign.center,
                        style: TextStyle(fontSize: 16, height: 1.4, color: look.soft),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            Starter(
              _start,
              tr('Ask anything', 'Demandez ce que vous voulez'),
              (sid) => setState(() => _id = sid),
              autofocus: true,
            ),
          ],
        ),
      ),
    );
  }
}
