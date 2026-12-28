using System;
using System.Diagnostics;
using System.IO;
using System.Net;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

internal static class Program
{
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    private static extern int MessageBox(IntPtr hWnd, string text, string caption, uint type);

    [STAThread]
    private static int Main(string[] args)
    {
        string root = Path.GetFullPath(AppDomain.CurrentDomain.BaseDirectory);

        if (HasNonEmptyArg(args))
        {
            string action;
            if (TryParseRemoteCommand(args, out action))
            {
                return SendRemoteCommand(root, action);
            }

            // Any non-empty unknown argument should never launch a new GUI window
            return 1;
        }

        if (IsServerRunning(root))
        {
            return 0;
        }

        string serverPy = Path.Combine(root, "server.py");
        if (!File.Exists(serverPy))
        {
            ShowError("server.py が見つかりません。\n\n" + serverPy);
            return 1;
        }

        string pythonExe = FindPythonExecutable();
        if (pythonExe == null)
        {
            ShowError("Python（pythonw.exe / python.exe）が見つかりませんでした。");
            return 1;
        }

        return Start(pythonExe, Quote(serverPy), root);
    }

    private static bool HasNonEmptyArg(string[] args)
    {
        if (args == null) return false;
        foreach (string arg in args)
        {
            if (!string.IsNullOrWhiteSpace(arg))
            {
                return true;
            }
        }
        return false;
    }

    private static bool TryParseRemoteCommand(string[] args, out string action)
    {
        action = null;
        for (int i = 0; i < args.Length; i++)
        {
            string raw = args[i];
            if (string.IsNullOrWhiteSpace(raw)) continue;
            string trimmed = raw.Trim();

            if (string.Equals(trimmed, "--cmd", StringComparison.OrdinalIgnoreCase) && i + 1 < args.Length)
            {
                if (TryNormalizeAction(args[i + 1], out action))
                {
                    return true;
                }
                continue;
            }

            if (trimmed.StartsWith("--cmd=", StringComparison.OrdinalIgnoreCase))
            {
                if (TryNormalizeAction(trimmed.Substring(6), out action))
                {
                    return true;
                }
                continue;
            }

            if (TryNormalizeAction(trimmed, out action))
            {
                return true;
            }
        }
        return false;
    }

    private static bool TryNormalizeAction(string raw, out string action)
    {
        action = null;
        if (string.IsNullOrWhiteSpace(raw)) return false;
        string cleaned = raw.Trim().TrimStart('-', '/').ToLowerInvariant();
        switch (cleaned)
        {
            case "play/pause":
            case "play-pause":
            case "playpause":
            case "toggle":
                action = "play-pause";
                return true;
            default:
                return false;
        }
    }

    private static bool TryReadRemoteInfo(string root, out int port, out string token)
    {
        port = 0;
        token = null;
        try
        {
            string remoteJsonPath = Path.Combine(root, "remote.json");
            if (!File.Exists(remoteJsonPath))
            {
                return false;
            }

            string jsonText = File.ReadAllText(remoteJsonPath, Encoding.UTF8);
            Match portMatch = Regex.Match(jsonText, "\"port\"\\s*:\\s*(\\d+)");
            Match tokenMatch = Regex.Match(jsonText, "\"token\"\\s*:\\s*\"([a-fA-F0-9]+)\"");
            if (!portMatch.Success || !tokenMatch.Success)
            {
                return false;
            }

            if (!int.TryParse(portMatch.Groups[1].Value, out port) || port <= 0 || port > 65535)
            {
                return false;
            }

            token = tokenMatch.Groups[1].Value;
            return true;
        }
        catch
        {
            return false;
        }
    }

    private static bool IsServerRunning(string root)
    {
        int port;
        string token;
        if (!TryReadRemoteInfo(root, out port, out token))
        {
            return false;
        }

        try
        {
            HttpWebRequest request = (HttpWebRequest)WebRequest.Create("http://127.0.0.1:" + port + "/api/health");
            request.Method = "GET";
            request.Proxy = null;
            request.Timeout = 250;
            request.ReadWriteTimeout = 250;
            request.KeepAlive = false;

            using (HttpWebResponse response = (HttpWebResponse)request.GetResponse())
            {
                return response.StatusCode == HttpStatusCode.OK;
            }
        }
        catch
        {
            return false;
        }
    }

    private static int SendRemoteCommand(string root, string action)
    {
        try
        {
            int port;
            string token;
            if (!TryReadRemoteInfo(root, out port, out token))
            {
                return 0;
            }

            byte[] body = Encoding.UTF8.GetBytes("{\"action\":\"" + action + "\"}");

            HttpWebRequest request = (HttpWebRequest)WebRequest.Create("http://127.0.0.1:" + port + "/api/command");
            request.Method = "POST";
            request.Proxy = null;
            request.Timeout = 400;
            request.ReadWriteTimeout = 400;
            request.KeepAlive = false;
            request.ContentType = "application/json; charset=utf-8";
            request.ContentLength = body.Length;
            request.Headers["X-FocusNoise-Token"] = token;

            using (Stream reqStream = request.GetRequestStream())
            {
                reqStream.Write(body, 0, body.Length);
            }

            using (HttpWebResponse response = (HttpWebResponse)request.GetResponse())
            {
                // Completed cleanly
            }
        }
        catch
        {
            // FocusNoise is not running or unavailable: do nothing silently
        }
        return 0;
    }

    private static string FindPythonExecutable()
    {
        string pathEnv = Environment.GetEnvironmentVariable("PATH") ?? "";
        string[] dirs = pathEnv.Split(new[] { Path.PathSeparator }, StringSplitOptions.RemoveEmptyEntries);
        string[] candidates = { "pythonw.exe", "python.exe" };

        foreach (string exeName in candidates)
        {
            foreach (string rawDir in dirs)
            {
                string dir = rawDir.Trim().Trim('"');
                if (string.IsNullOrEmpty(dir)) continue;
                try
                {
                    string candidate = Path.Combine(dir, exeName);
                    if (File.Exists(candidate))
                    {
                        return candidate;
                    }
                }
                catch
                {
                    // Skip invalid PATH entries
                }
            }
        }
        return null;
    }

    private static void ShowError(string text)
    {
        MessageBox(IntPtr.Zero, text, "FocusNoise", 0x10);
    }

    private static string Quote(string value)
    {
        string trimmed = value.TrimEnd('\\');
        return "\"" + trimmed.Replace("\"", "\\\"") + "\"";
    }

    private static int Start(string fileName, string arguments, string workingDirectory)
    {
        var info = new ProcessStartInfo
        {
            FileName = fileName,
            Arguments = arguments,
            WorkingDirectory = workingDirectory,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        Process.Start(info);
        return 0;
    }
}
