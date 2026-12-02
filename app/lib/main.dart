import 'package:flutter/material.dart';
import 'remote_view_page.dart';

void main() {
  runApp(const NexDeskApp());
}

class NexDeskApp extends StatelessWidget {
  const NexDeskApp({super.key});

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'NexDesk 远程桌面',
      debugShowCheckedModeBanner: false,
      theme: ThemeData(
        colorSchemeSeed: const Color(0xFF2563EB),
        useMaterial3: true,
      ),
      home: const HomePage(),
    );
  }
}

/// 仿 UU 远程风格的跨平台首页（适配 Windows 桌面端与 Android 移动端）
class HomePage extends StatefulWidget {
  const HomePage({super.key});

  @override
  State<HomePage> createState() => _HomePageState();
}

class _HomePageState extends State<HomePage> {
  final TextEditingController _partnerIdController = TextEditingController();
  final TextEditingController _passwordController = TextEditingController();
  bool _allowRemote = true;

  // 后续通过 flutter_rust_bridge 从 nex-ffi 获取
  final String _myDeviceId = '295 308 395';
  final String _tempPassword = '••••••';

  @override
  void dispose() {
    _partnerIdController.dispose();
    _passwordController.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: const Color(0xFFF5F7FA),
      appBar: AppBar(
        title: const Text('NexDesk 远程协助'),
        backgroundColor: Colors.white,
        surfaceTintColor: Colors.white,
      ),
      body: Center(
        child: ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 720),
          child: ListView(
            padding: const EdgeInsets.all(20),
            children: [
              // 本设备卡片
              Card(
                elevation: 0,
                color: Colors.white,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(12),
                  side: const BorderSide(color: Color(0xFFE5E7EB)),
                ),
                child: Padding(
                  padding: const EdgeInsets.all(20),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Row(
                        mainAxisAlignment: MainAxisAlignment.spaceBetween,
                        children: [
                          const Text(
                            '本设备',
                            style: TextStyle(fontSize: 18, fontWeight: FontWeight.w600),
                          ),
                          Switch(
                            value: _allowRemote,
                            onChanged: (v) => setState(() => _allowRemote = v),
                          ),
                        ],
                      ),
                      const SizedBox(height: 12),
                      Text('本设备 ID', style: TextStyle(color: Colors.grey[600])),
                      const SizedBox(height: 4),
                      Text(
                        _myDeviceId,
                        style: const TextStyle(
                          fontSize: 28,
                          fontWeight: FontWeight.bold,
                          letterSpacing: 1.5,
                        ),
                      ),
                      const SizedBox(height: 12),
                      Text('临时验证码：$_tempPassword', style: TextStyle(color: Colors.grey[700])),
                    ],
                  ),
                ),
              ),
              const SizedBox(height: 16),
              // 远控伙伴设备卡片
              Card(
                elevation: 0,
                color: Colors.white,
                shape: RoundedRectangleBorder(
                  borderRadius: BorderRadius.circular(12),
                  side: const BorderSide(color: Color(0xFFE5E7EB)),
                ),
                child: Padding(
                  padding: const EdgeInsets.all(20),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      const Text(
                        '远控伙伴设备',
                        style: TextStyle(fontSize: 18, fontWeight: FontWeight.w600),
                      ),
                      const SizedBox(height: 12),
                      TextField(
                        controller: _partnerIdController,
                        keyboardType: TextInputType.number,
                        maxLength: 9,
                        decoration: const InputDecoration(
                          labelText: '伙伴的 9 位设备 ID',
                          border: OutlineInputBorder(),
                        ),
                      ),
                      const SizedBox(height: 12),
                      TextField(
                        controller: _passwordController,
                        obscureText: true,
                        decoration: const InputDecoration(
                          labelText: '临时验证码',
                          border: OutlineInputBorder(),
                        ),
                      ),
                      const SizedBox(height: 16),
                      SizedBox(
                        width: double.infinity,
                        height: 46,
                        child: FilledButton(
                          onPressed: () {
                            final targetId = _partnerIdController.text.trim();
                            if (targetId.length != 9) {
                              ScaffoldMessenger.of(context).showSnackBar(
                                const SnackBar(content: Text('请输入 9 位数字设备 ID')),
                              );
                              return;
                            }
                            Navigator.of(context).push(
                              MaterialPageRoute(
                                builder: (_) => RemoteViewPage(targetDeviceId: targetId),
                              ),
                            );
                          },
                          child: const Text('发起远程控制'),
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }
}
