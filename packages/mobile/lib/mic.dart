import 'package:cupertino_ui/cupertino_ui.dart';
import 'package:flutter/services.dart';
import 'package:speech_to_text/speech_recognition_result.dart';
import 'package:speech_to_text/speech_to_text.dart';

import 'look.dart';
import 'words.dart';

/// Writes what the user says at the end of a text. The phone recognises it by itself: the voice goes
/// nowhere.
class Mic extends ChangeNotifier {
  Mic(this._text);
  final TextEditingController _text;
  static final _speech = SpeechToText();
  static Mic? _user;

  bool active = false;
  String _before = '';
  bool _over = false;

  /// Starts or stops, and says what prevents it.
  Future<String?> toggle() async {
    if (active) {
      await stop();
      return null;
    }
    final ready = await _speech.initialize(
      onError: (_) => _user?._ended(),
      onStatus: (status) {
        if (status == SpeechToText.doneStatus) _user?._ended();
      },
    );
    if (_over) return null;
    if (!ready) {
      return tr(
        'Dictation is off. Allow the microphone and speech recognition in the iPhone settings.',
        'La dictée est bloquée. Autorisez le micro et la reconnaissance vocale dans les réglages de l’iPhone.',
      );
    }
    _user = this;
    final own = _text.text.trimRight();
    _before = own.isEmpty ? '' : '$own ';
    try {
      await _speech.listen(
        onResult: _heard,
        listenOptions: SpeechListenOptions(
          onDevice: true,
          listenMode: ListenMode.dictation,
          listenFor: const Duration(minutes: 5),
          pauseFor: const Duration(seconds: 6),
        ),
      );
    } on ListenFailedException {
      return tr(
        'This iPhone cannot dictate in its language without the internet. Use the microphone of the keyboard.',
        'Cet iPhone ne sait pas dicter dans sa langue sans Internet. Utilisez le micro du clavier.',
      );
    }
    active = true;
    HapticFeedback.lightImpact();
    notifyListeners();
    return null;
  }

  void _heard(SpeechRecognitionResult result) {
    if (_over || !active) return;
    final text = '$_before${result.recognizedWords}';
    _text.value = TextEditingValue(
      text: text,
      selection: TextSelection.collapsed(offset: text.length),
    );
  }

  void _ended() {
    if (!active || _over) return;
    active = false;
    notifyListeners();
  }

  Future<void> stop() async {
    if (!active) return;
    _ended();
    await _speech.stop();
  }

  @override
  void dispose() {
    if (active) _speech.cancel();
    _over = true;
    if (_user == this) _user = null;
    super.dispose();
  }
}

class MicButton extends StatelessWidget {
  const MicButton(this.mic, {super.key});
  final Mic mic;

  @override
  Widget build(BuildContext context) => ListenableBuilder(
    listenable: mic,
    builder: (context, _) => Press(
      onTap: () async {
        final wrong = await mic.toggle();
        if (wrong != null && context.mounted) tell(context, wrong);
      },
      label: mic.active ? tr('Stop dictation', 'Arrêter la dictée') : tr('Dictate', 'Dicter'),
      child: Container(
        width: 44,
        height: 44,
        decoration: BoxDecoration(shape: BoxShape.circle, color: mic.active ? Look.red : null),
        child: Icon(
          CupertinoIcons.mic,
          size: 22,
          color: mic.active ? CupertinoColors.white : Look.of(context).ink,
        ),
      ),
    ),
  );
}
