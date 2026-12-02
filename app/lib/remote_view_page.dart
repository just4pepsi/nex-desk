import 'dart:async';
import 'dart:typed_data';
import 'dart:ui' as ui;
import 'package:flutter/material.dart';
import 'src/rust/api.dart';

/// 远程桌面画面渲染与键鼠控制页面
class RemoteViewPage extends StatefulWidget {
  final String targetDeviceId;

  const RemoteViewPage({super.key, required this.targetDeviceId});

  @override
  State<RemoteViewPage> createState() => _RemoteViewPageState();
}

class _RemoteViewPageState extends State<RemoteViewPage> {
  ui.Image? _currentFrame;
  Timer? _pollTimer;

  @override
  void initState() {
    super.initState();
    // 约 30fps 轮询 nex-ffi 最新视频帧（生成 FRB 绑定后替换为 takeLatestVideoFrame()）
    _pollTimer = Timer.periodic(const Duration(milliseconds: 33), (_) {
      _pollFrame();
    });
  }

  Future<void> _pollFrame() async {
    final frame = await takeLatestVideoFrame();
    if (frame == null) return;
    _decodeRgba(frame.rgba, frame.width, frame.height);
  }

  // ignore: unused_element
  void _decodeRgba(Uint8List rgba, int width, int height) {
    ui.decodeImageFromPixels(
      rgba,
      width,
      height,
      ui.PixelFormat.rgba8888,
      (img) {
        if (!mounted) {
          img.dispose();
          return;
        }
        setState(() {
          _currentFrame?.dispose();
          _currentFrame = img;
        });
      },
    );
  }

  @override
  void dispose() {
    _pollTimer?.cancel();
    _currentFrame?.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: Colors.black,
      appBar: AppBar(
        title: Text('正在控制: ${widget.targetDeviceId}'),
        backgroundColor: Colors.black87,
        foregroundColor: Colors.white,
      ),
      body: LayoutBuilder(
        builder: (context, constraints) {
          return Listener(
            onPointerHover: (e) {
              final xNorm = (e.localPosition.dx / constraints.maxWidth).clamp(0.0, 1.0);
              final yNorm = (e.localPosition.dy / constraints.maxHeight).clamp(0.0, 1.0);
              sendMouseMove(xNorm: xNorm, yNorm: yNorm);
            },
            onPointerMove: (e) {
              final xNorm = (e.localPosition.dx / constraints.maxWidth).clamp(0.0, 1.0);
              final yNorm = (e.localPosition.dy / constraints.maxHeight).clamp(0.0, 1.0);
              sendMouseMove(xNorm: xNorm, yNorm: yNorm);
            },
            onPointerDown: (_) {
              sendMouseButton(button: 0, pressed: true);
            },
            onPointerUp: (_) {
              sendMouseButton(button: 0, pressed: false);
            },
            child: Center(
              child: _currentFrame == null
                  ? const Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        CircularProgressIndicator(color: Colors.white),
                        SizedBox(height: 16),
                        Text('正在等待被控端画面...', style: TextStyle(color: Colors.white70)),
                      ],
                    )
                  : RawImage(
                      image: _currentFrame,
                      fit: BoxFit.contain,
                      width: constraints.maxWidth,
                      height: constraints.maxHeight,
                    ),
            ),
          );
        },
      ),
    );
  }
}
