using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Compression;
using System.Reflection;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace AnvilPackaging
{
    public class PackagingException : Exception
    {
        public PackagingException(string message) : base(message) { }
    }

    sealed class ManifestFileEntry
    {
        public string RelativePath;
        public long Bytes;
        public string Sha256;
    }

    sealed class OwnedManifest
    {
        public string Version;
        public string ManifestSha256;
        public List<ManifestFileEntry> Entries;
        public Dictionary<string, ManifestFileEntry> ByPath;
    }

    static class MiniJson
    {
        static void SkipWhitespace(string text, ref int index)
        {
            while (index < text.Length)
            {
                char c = text[index];
                if (c == ' ' || c == '\t' || c == '\r' || c == '\n')
                {
                    index++;
                }
                else
                {
                    break;
                }
            }
        }

        static void Expect(string text, ref int index, char expected)
        {
            if (index >= text.Length || text[index] != expected)
            {
                throw new FormatException("Expected '" + expected + "' at JSON offset " + index + ".");
            }
            index++;
        }

        static string ParseString(string text, ref int index)
        {
            Expect(text, ref index, '"');
            StringBuilder builder = new StringBuilder();
            while (index < text.Length)
            {
                char c = text[index++];
                if (c == '"')
                {
                    return builder.ToString();
                }
                if (c < 0x20)
                {
                    throw new FormatException("Control character in JSON string.");
                }
                if (c != '\\')
                {
                    builder.Append(c);
                    continue;
                }
                if (index >= text.Length)
                {
                    throw new FormatException("Truncated JSON escape.");
                }
                char escape = text[index++];
                switch (escape)
                {
                    case '"': builder.Append('"'); break;
                    case '\\': builder.Append('\\'); break;
                    case '/': builder.Append('/'); break;
                    case 'b': builder.Append('\b'); break;
                    case 'f': builder.Append('\f'); break;
                    case 'n': builder.Append('\n'); break;
                    case 'r': builder.Append('\r'); break;
                    case 't': builder.Append('\t'); break;
                    case 'u':
                        if (index + 4 > text.Length)
                        {
                            throw new FormatException("Truncated JSON unicode escape.");
                        }
                        int code;
                        if (!int.TryParse(text.Substring(index, 4), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out code))
                        {
                            throw new FormatException("Invalid JSON unicode escape.");
                        }
                        builder.Append((char)code);
                        index += 4;
                        break;
                    default:
                        throw new FormatException("Invalid JSON escape.");
                }
            }
            throw new FormatException("Unterminated JSON string.");
        }

        static object ParseNumber(string text, ref int index)
        {
            int start = index;
            if (index < text.Length && text[index] == '-')
            {
                index++;
            }
            while (index < text.Length && char.IsDigit(text[index]))
            {
                index++;
            }
            bool isFloat = false;
            if (index < text.Length && text[index] == '.')
            {
                isFloat = true;
                index++;
                while (index < text.Length && char.IsDigit(text[index]))
                {
                    index++;
                }
            }
            if (index < text.Length && (text[index] == 'e' || text[index] == 'E'))
            {
                isFloat = true;
                index++;
                if (index < text.Length && (text[index] == '+' || text[index] == '-'))
                {
                    index++;
                }
                while (index < text.Length && char.IsDigit(text[index]))
                {
                    index++;
                }
            }
            string raw = text.Substring(start, index - start);
            if (raw.Length == 0 || raw == "-")
            {
                throw new FormatException("Invalid JSON number.");
            }
            if (!isFloat)
            {
                long integer;
                if (long.TryParse(raw, NumberStyles.Integer, CultureInfo.InvariantCulture, out integer))
                {
                    return integer;
                }
            }
            double floating;
            if (!double.TryParse(raw, NumberStyles.Float, CultureInfo.InvariantCulture, out floating))
            {
                throw new FormatException("Invalid JSON number.");
            }
            return floating;
        }

        static object ParseValue(string text, ref int index)
        {
            SkipWhitespace(text, ref index);
            if (index >= text.Length)
            {
                throw new FormatException("Unexpected end of JSON.");
            }
            char c = text[index];
            if (c == '{')
            {
                index++;
                Dictionary<string, object> obj = new Dictionary<string, object>(StringComparer.Ordinal);
                SkipWhitespace(text, ref index);
                if (index < text.Length && text[index] == '}')
                {
                    index++;
                    return obj;
                }
                while (true)
                {
                    SkipWhitespace(text, ref index);
                    string key = ParseString(text, ref index);
                    SkipWhitespace(text, ref index);
                    Expect(text, ref index, ':');
                    object value = ParseValue(text, ref index);
                    obj[key] = value;
                    SkipWhitespace(text, ref index);
                    if (index >= text.Length)
                    {
                        throw new FormatException("Unterminated JSON object.");
                    }
                    if (text[index] == ',')
                    {
                        index++;
                        continue;
                    }
                    if (text[index] == '}')
                    {
                        index++;
                        return obj;
                    }
                    throw new FormatException("Expected ',' or '}' at JSON offset " + index + ".");
                }
            }
            if (c == '[')
            {
                index++;
                List<object> list = new List<object>();
                SkipWhitespace(text, ref index);
                if (index < text.Length && text[index] == ']')
                {
                    index++;
                    return list;
                }
                while (true)
                {
                    list.Add(ParseValue(text, ref index));
                    SkipWhitespace(text, ref index);
                    if (index >= text.Length)
                    {
                        throw new FormatException("Unterminated JSON array.");
                    }
                    if (text[index] == ',')
                    {
                        index++;
                        continue;
                    }
                    if (text[index] == ']')
                    {
                        index++;
                        return list;
                    }
                    throw new FormatException("Expected ',' or ']' at JSON offset " + index + ".");
                }
            }
            if (c == '"')
            {
                return ParseString(text, ref index);
            }
            if (c == '-' || (c >= '0' && c <= '9'))
            {
                return ParseNumber(text, ref index);
            }
            if (string.CompareOrdinal(text, index, "true", 0, 4) == 0)
            {
                index += 4;
                return true;
            }
            if (string.CompareOrdinal(text, index, "false", 0, 5) == 0)
            {
                index += 5;
                return false;
            }
            if (string.CompareOrdinal(text, index, "null", 0, 4) == 0)
            {
                index += 4;
                return null;
            }
            throw new FormatException("Unexpected JSON token at offset " + index + ".");
        }

        public static object Parse(string text)
        {
            int index = 0;
            object value = ParseValue(text, ref index);
            SkipWhitespace(text, ref index);
            if (index != text.Length)
            {
                throw new FormatException("Trailing content after JSON document.");
            }
            return value;
        }
    }

    static class Core
    {
        public const string AppId = "anvil-desktop";
        public const string MarkerFileName = ".anvil-install";
        public const string ManifestFileName = "manifest.json";
        public const string BackupSuffix = ".anvil-backup";
        public const string PayloadMagic = "ANVILPKG";
        public const int FooterSize = 56;
        public static string LogPath = "";

        static readonly string[] DisposablePrefixes = new string[]
        {
            ".anvil-staging-",
            ".anvil-old-",
            ".anvil-backup-old-",
            ".anvil-rollback-",
            ".anvil-new-"
        };

        sealed class OwnedDeletionPlan
        {
            public string Root;
            public List<string> DeleteFiles = new List<string>();
            public List<string> RemoveDirectories = new List<string>();
            public List<string> Preserved = new List<string>();
        }

        public static void Log(string message)
        {
            try
            {
                Console.Error.WriteLine(message);
            }
            catch
            {
                // No console attached (WinExe) is fine; optional log file captures diagnostics.
            }
            if (!string.IsNullOrEmpty(LogPath))
            {
                try
                {
                    File.AppendAllText(LogPath, message + Environment.NewLine, new UTF8Encoding(false));
                }
                catch
                {
                    // Best-effort diagnostic logging.
                }
            }
        }

        public static string DefaultInstallDir()
        {
            string local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData);
            if (string.IsNullOrEmpty(local))
            {
                string profile = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
                if (string.IsNullOrEmpty(profile))
                {
                    throw new PackagingException("Could not resolve a per-user install directory.");
                }
                local = Path.Combine(profile, "AppData", "Local");
            }
            return Path.Combine(local, "Programs", "Anvil Desktop");
        }

        static string NormalizePathForCompare(string path)
        {
            return Path.GetFullPath(path).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
        }

        static void AddDataRoot(List<string> roots, string baseDir, params string[] relativeSegments)
        {
            if (string.IsNullOrEmpty(baseDir))
            {
                return;
            }
            try
            {
                string combined = baseDir;
                foreach (string segment in relativeSegments)
                {
                    combined = Path.Combine(combined, segment);
                }
                string full = NormalizePathForCompare(combined);
                foreach (string existing in roots)
                {
                    if (string.Equals(existing, full, StringComparison.OrdinalIgnoreCase))
                    {
                        return;
                    }
                }
                roots.Add(full);
            }
            catch
            {
                // Ignore malformed environment path components; the explicit override is checked elsewhere.
            }
        }

        static List<string> AnvilDataRoots()
        {
            List<string> roots = new List<string>();
            AddDataRoot(roots, Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData), "com.anvil.desktop");
            AddDataRoot(roots, Environment.GetEnvironmentVariable("APPDATA"), "com.anvil.desktop");
            string runeRoot = Environment.GetEnvironmentVariable("RUNE_DIRS_ROOT");
            if (!string.IsNullOrEmpty(runeRoot))
            {
                AddDataRoot(roots, runeRoot, "data", "com.anvil.desktop");
            }
            return roots;
        }

        static void ValidateAgainstDataRoots(string path)
        {
            string candidate;
            try
            {
                candidate = NormalizePathForCompare(path);
            }
            catch
            {
                return;
            }
            List<string> roots = AnvilDataRoots();
            foreach (string root in roots)
            {
                if (IsSameOrUnder(candidate, root) || IsSameOrUnder(root, candidate))
                {
                    throw new PackagingException("Refusing a path that overlaps Anvil Desktop user data (" + root + "): " + candidate);
                }
            }
        }

        public static string NormalizeInstallDir(string raw)
        {
            if (raw == null)
            {
                throw new PackagingException("An install directory is required.");
            }
            string trimmed = raw.Trim().Trim('"').Trim();
            if (trimmed.Length == 0)
            {
                throw new PackagingException("An install directory is required.");
            }
            if (trimmed.IndexOf('\r') >= 0 || trimmed.IndexOf('\n') >= 0)
            {
                throw new PackagingException("The install directory must not contain line breaks.");
            }
            if (!Path.IsPathRooted(trimmed))
            {
                throw new PackagingException("The install directory must be an absolute path.");
            }
            string full;
            try
            {
                full = Path.GetFullPath(trimmed);
            }
            catch (Exception error)
            {
                throw new PackagingException("The install directory is invalid: " + error.Message);
            }
            if (full.StartsWith(@"\\", StringComparison.Ordinal))
            {
                throw new PackagingException("UNC or network install paths are not supported.");
            }
            string withoutTrailing = full.TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            if (withoutTrailing.Length == 0 || withoutTrailing.EndsWith(":", StringComparison.Ordinal))
            {
                throw new PackagingException("Refusing to use a drive root as the install directory.");
            }
            string systemRoot = Environment.GetFolderPath(Environment.SpecialFolder.Windows);
            if (string.IsNullOrEmpty(systemRoot))
            {
                systemRoot = Environment.GetEnvironmentVariable("SystemRoot") ?? @"C:\Windows";
            }
            if (IsSameOrUnder(withoutTrailing, systemRoot))
            {
                throw new PackagingException("Refusing to install under the Windows system directory.");
            }
            string[] forbiddenFolders = new string[]
            {
                Environment.GetFolderPath(Environment.SpecialFolder.UserProfile),
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                Environment.GetFolderPath(Environment.SpecialFolder.MyDocuments),
                Environment.GetFolderPath(Environment.SpecialFolder.ApplicationData),
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData),
                Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles),
                Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86),
                Environment.GetFolderPath(Environment.SpecialFolder.Programs),
                Environment.GetFolderPath(Environment.SpecialFolder.StartMenu)
            };
            foreach (string folder in forbiddenFolders)
            {
                if (string.IsNullOrEmpty(folder))
                {
                    continue;
                }
                string trimmedFolder = NormalizePathForCompare(folder);
                if (WithoutTrailingEquals(withoutTrailing, trimmedFolder))
                {
                    throw new PackagingException("Refusing to install directly into a special user or system folder: " + folder);
                }
                string commonData = Environment.GetFolderPath(Environment.SpecialFolder.CommonApplicationData).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
                if (commonData.Length > 0 && IsSameOrUnder(withoutTrailing, commonData))
                {
                    throw new PackagingException("Refusing to install under ProgramData; Anvil Desktop is a per-user install.");
                }
                string programFiles = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
                if (programFiles.Length > 0 && IsSameOrUnder(withoutTrailing, programFiles))
                {
                    throw new PackagingException("Refusing to install under Program Files; Anvil Desktop is a per-user install.");
                }
                string programFilesX86 = Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
                if (programFilesX86.Length > 0 && IsSameOrUnder(withoutTrailing, programFilesX86))
                {
                    throw new PackagingException("Refusing to install under Program Files (x86); Anvil Desktop is a per-user install.");
                }
            }
            ValidateAgainstDataRoots(withoutTrailing);
            EnsureNoReparseTraversal(withoutTrailing);
            return withoutTrailing;
        }

        static bool WithoutTrailingEquals(string left, string right)
        {
            return string.Equals(left, right, StringComparison.OrdinalIgnoreCase);
        }

        static bool IsSameOrUnder(string candidate, string parent)
        {
            string p = Path.GetFullPath(parent).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            string c = Path.GetFullPath(candidate).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            if (string.Equals(c, p, StringComparison.OrdinalIgnoreCase))
            {
                return true;
            }
            return c.StartsWith(p + Path.DirectorySeparatorChar, StringComparison.OrdinalIgnoreCase);
        }

        public static bool IsReparsePoint(string path)
        {
            try
            {
                if (!File.Exists(path) && !Directory.Exists(path))
                {
                    return false;
                }
                FileAttributes attributes = File.GetAttributes(path);
                return (attributes & FileAttributes.ReparsePoint) != 0;
            }
            catch
            {
                return true;
            }
        }

        public static void EnsureNoReparseTraversal(string path)
        {
            string full = Path.GetFullPath(path);
            string root = Path.GetPathRoot(full);
            if (string.IsNullOrEmpty(root))
            {
                return;
            }
            string remainder = full.Substring(root.Length);
            string[] parts = remainder.Split(new char[] { Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar }, StringSplitOptions.RemoveEmptyEntries);
            string current = root;
            foreach (string part in parts)
            {
                current = Path.Combine(current, part);
                if (!Directory.Exists(current) && !File.Exists(current))
                {
                    continue;
                }
                FileAttributes attributes;
                try
                {
                    attributes = File.GetAttributes(current);
                }
                catch (Exception error)
                {
                    throw new PackagingException("Could not inspect path component " + current + ": " + error.Message);
                }
                if ((attributes & FileAttributes.ReparsePoint) != 0)
                {
                    throw new PackagingException("Refusing a path containing a directory or file reparse point: " + current);
                }
            }
        }

        public static void EnsureNoReparseTree(string dir)
        {
            if (!Directory.Exists(dir))
            {
                return;
            }
            FileAttributes rootAttributes = File.GetAttributes(dir);
            if ((rootAttributes & FileAttributes.ReparsePoint) != 0)
            {
                throw new PackagingException("Refusing a directory reparse point: " + dir);
            }
            foreach (string entry in Directory.GetFileSystemEntries(dir))
            {
                FileAttributes attributes = File.GetAttributes(entry);
                if ((attributes & FileAttributes.ReparsePoint) != 0)
                {
                    throw new PackagingException("Refusing a directory tree containing a reparse point: " + entry);
                }
                if ((attributes & FileAttributes.Directory) != 0)
                {
                    EnsureNoReparseTree(entry);
                }
            }
        }

        public static string MarkerPath(string dir)
        {
            return Path.Combine(dir, MarkerFileName);
        }

        static string Hex(byte[] bytes)
        {
            StringBuilder builder = new StringBuilder(bytes.Length * 2);
            for (int i = 0; i < bytes.Length; i++)
            {
                builder.Append(bytes[i].ToString("x2", CultureInfo.InvariantCulture));
            }
            return builder.ToString();
        }

        static bool IsSha256Hex(string value)
        {
            if (string.IsNullOrEmpty(value) || value.Length != 64)
            {
                return false;
            }
            for (int i = 0; i < value.Length; i++)
            {
                char c = value[i];
                bool hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f') || (c >= 'A' && c <= 'F');
                if (!hex)
                {
                    return false;
                }
            }
            return true;
        }

        static string Sha256File(string path)
        {
            try
            {
                using (FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.Read))
                using (SHA256 sha = SHA256.Create())
                {
                    return Hex(sha.ComputeHash(stream));
                }
            }
            catch (Exception error)
            {
                throw new PackagingException("Could not read package file " + path + ": " + error.Message);
            }
        }

        static string Sha256Bytes(byte[] bytes)
        {
            using (SHA256 sha = SHA256.Create())
            {
                return Hex(sha.ComputeHash(bytes));
            }
        }

        static string ValidateManifestPath(string raw)
        {
            if (string.IsNullOrEmpty(raw))
            {
                throw new PackagingException("Package manifest contains an empty path.");
            }
            if (raw[0] == '/' || raw.IndexOf('\\') >= 0 || raw.IndexOf(':') >= 0)
            {
                throw new PackagingException("Package manifest contains an unsafe path: " + raw);
            }
            if (raw.EndsWith("/", StringComparison.Ordinal))
            {
                throw new PackagingException("Package manifest contains a directory path: " + raw);
            }
            char[] invalid = Path.GetInvalidFileNameChars();
            string[] segments = raw.Split('/');
            foreach (string segment in segments)
            {
                if (segment.Length == 0 || segment == "." || segment == "..")
                {
                    throw new PackagingException("Package manifest contains an unsafe path segment: " + raw);
                }
                if (segment[segment.Length - 1] == '.' || segment[segment.Length - 1] == ' ')
                {
                    throw new PackagingException("Package manifest path segment has a trailing dot or space: " + raw);
                }
                for (int i = 0; i < segment.Length; i++)
                {
                    char c = segment[i];
                    if (c < 0x20 || Array.IndexOf(invalid, c) >= 0)
                    {
                        throw new PackagingException("Package manifest contains an invalid path character: " + raw);
                    }
                }
            }
            string lower = raw.ToLowerInvariant();
            if (lower == MarkerFileName || lower == ManifestFileName)
            {
                throw new PackagingException("Package manifest must not list package metadata as a payload file: " + raw);
            }
            return raw;
        }

        static OwnedManifest ReadPackageManifest(string dir, string expectedVersion)
        {
            string manifestPath = Path.Combine(dir, ManifestFileName);
            if (!File.Exists(manifestPath))
            {
                throw new PackagingException("Package manifest.json is missing from " + dir);
            }
            if (IsReparsePoint(manifestPath))
            {
                throw new PackagingException("Package manifest.json is a reparse point: " + manifestPath);
            }
            byte[] manifestBytes;
            try
            {
                manifestBytes = File.ReadAllBytes(manifestPath);
            }
            catch (Exception error)
            {
                throw new PackagingException("Could not read package manifest.json: " + error.Message);
            }
            string manifestHash = Sha256Bytes(manifestBytes);
            string text;
            try
            {
                text = new UTF8Encoding(false, true).GetString(manifestBytes);
            }
            catch (Exception error)
            {
                throw new PackagingException("Package manifest.json is not valid UTF-8: " + error.Message);
            }
            object parsed;
            try
            {
                parsed = MiniJson.Parse(text);
            }
            catch (Exception error)
            {
                throw new PackagingException("Package manifest.json is not valid JSON: " + error.Message);
            }
            Dictionary<string, object> root = parsed as Dictionary<string, object>;
            if (root == null)
            {
                throw new PackagingException("Package manifest.json root is not an object.");
            }
            object schemaValue;
            if (!root.TryGetValue("schema", out schemaValue) || !(schemaValue is long) || (long)schemaValue != 1)
            {
                throw new PackagingException("Package manifest.json has an unsupported schema.");
            }
            object appValue;
            if (!root.TryGetValue("app", out appValue) || !(appValue is string) || !string.Equals((string)appValue, AppId, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Package manifest.json app identity does not match " + AppId + ".");
            }
            object versionValue;
            if (!root.TryGetValue("version", out versionValue) || !(versionValue is string) || string.IsNullOrEmpty((string)versionValue))
            {
                throw new PackagingException("Package manifest.json is missing its version.");
            }
            string manifestVersion = (string)versionValue;
            if (!string.IsNullOrEmpty(expectedVersion) && !string.Equals(manifestVersion, expectedVersion, StringComparison.Ordinal))
            {
                throw new PackagingException("Package manifest version " + manifestVersion + " does not match expected version " + expectedVersion + ".");
            }
            object filesValue;
            if (!root.TryGetValue("files", out filesValue) || !(filesValue is List<object>))
            {
                throw new PackagingException("Package manifest.json files list is missing or invalid.");
            }
            List<object> files = (List<object>)filesValue;
            if (files.Count == 0)
            {
                throw new PackagingException("Package manifest.json lists no payload files.");
            }
            OwnedManifest manifest = new OwnedManifest();
            manifest.Version = manifestVersion;
            manifest.ManifestSha256 = manifestHash;
            manifest.Entries = new List<ManifestFileEntry>();
            manifest.ByPath = new Dictionary<string, ManifestFileEntry>(StringComparer.OrdinalIgnoreCase);
            foreach (object item in files)
            {
                Dictionary<string, object> entryObject = item as Dictionary<string, object>;
                if (entryObject == null)
                {
                    throw new PackagingException("Package manifest.json contains a non-object file entry.");
                }
                object pathValue;
                object bytesValue;
                object shaValue;
                if (!entryObject.TryGetValue("path", out pathValue) || !(pathValue is string))
                {
                    throw new PackagingException("Package manifest.json file entry is missing a path.");
                }
                if (!entryObject.TryGetValue("bytes", out bytesValue) || !(bytesValue is long) || (long)bytesValue < 0)
                {
                    throw new PackagingException("Package manifest.json file entry has invalid bytes: " + pathValue);
                }
                if (!entryObject.TryGetValue("sha256", out shaValue) || !(shaValue is string) || !IsSha256Hex((string)shaValue))
                {
                    throw new PackagingException("Package manifest.json file entry has invalid SHA-256: " + pathValue);
                }
                string relative = ValidateManifestPath((string)pathValue);
                if (manifest.ByPath.ContainsKey(relative))
                {
                    throw new PackagingException("Package manifest.json lists a duplicate path: " + relative);
                }
                ManifestFileEntry entry = new ManifestFileEntry();
                entry.RelativePath = relative;
                entry.Bytes = (long)bytesValue;
                entry.Sha256 = ((string)shaValue).ToLowerInvariant();
                manifest.Entries.Add(entry);
                manifest.ByPath[relative] = entry;
            }
            return manifest;
        }

        public static void WriteMarker(string dir, string installDir, bool shellIntegration)
        {
            OwnedManifest manifest = ReadPackageManifest(dir, BuildInfo.Version);
            string content =
                "app=" + AppId + "\n" +
                "version=" + BuildInfo.Version + "\n" +
                "install_dir=" + installDir + "\n" +
                "shell_integration=" + (shellIntegration ? "1" : "0") + "\n" +
                "manifest_sha256=" + manifest.ManifestSha256 + "\n";
            File.WriteAllText(MarkerPath(dir), content, new UTF8Encoding(false));
        }

        public static Dictionary<string, string> ReadMarker(string dir)
        {
            string marker = MarkerPath(dir);
            if (!File.Exists(marker))
            {
                return null;
            }
            try
            {
                FileAttributes attributes = File.GetAttributes(marker);
                if ((attributes & FileAttributes.ReparsePoint) != 0)
                {
                    return null;
                }
                if (new FileInfo(marker).Length > 65536)
                {
                    return null;
                }
                Dictionary<string, string> values = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
                foreach (string line in File.ReadAllLines(marker, Encoding.UTF8))
                {
                    int split = line.IndexOf('=');
                    if (split <= 0)
                    {
                        continue;
                    }
                    values[line.Substring(0, split).Trim()] = line.Substring(split + 1).Trim();
                }
                if (!values.ContainsKey("app") || !values.ContainsKey("install_dir"))
                {
                    return null;
                }
                return values;
            }
            catch
            {
                return null;
            }
        }

        static OwnedManifest LoadOwnedManifest(string dir, string expectedInstallDir)
        {
            if (!Directory.Exists(dir))
            {
                throw new PackagingException("Anvil Desktop directory does not exist: " + dir);
            }
            if (IsReparsePoint(dir))
            {
                throw new PackagingException("Refusing a directory reparse point: " + dir);
            }
            Dictionary<string, string> marker = ReadMarker(dir);
            if (marker == null)
            {
                throw new PackagingException("Ownership marker " + MarkerFileName + " is missing or unreadable in " + dir);
            }
            string app;
            if (!marker.TryGetValue("app", out app) || !string.Equals(app, AppId, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Ownership marker app identity does not match Anvil Desktop in " + dir);
            }
            string recorded;
            if (!marker.TryGetValue("install_dir", out recorded) || string.IsNullOrEmpty(recorded))
            {
                throw new PackagingException("Ownership marker is missing its recorded install_dir in " + dir);
            }
            string recordedFull;
            string expectedFull;
            try
            {
                recordedFull = NormalizePathForCompare(recorded);
                expectedFull = NormalizePathForCompare(expectedInstallDir);
            }
            catch (Exception error)
            {
                throw new PackagingException("Ownership marker path is invalid: " + error.Message);
            }
            if (!string.Equals(recordedFull, expectedFull, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Ownership marker install_dir does not match " + expectedFull + " (recorded " + recordedFull + ")");
            }
            string version;
            if (!marker.TryGetValue("version", out version) || string.IsNullOrEmpty(version))
            {
                throw new PackagingException("Ownership marker is missing its version in " + dir);
            }
            string recordedManifestHash;
            if (!marker.TryGetValue("manifest_sha256", out recordedManifestHash) || !IsSha256Hex(recordedManifestHash))
            {
                throw new PackagingException("Ownership marker is missing a valid manifest SHA-256 in " + dir);
            }
            OwnedManifest manifest = ReadPackageManifest(dir, version);
            if (!string.Equals(manifest.ManifestSha256, recordedManifestHash, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Package manifest verification failed: manifest.json does not match the ownership marker in " + dir);
            }
            return manifest;
        }

        static void RequireOwnedInstall(string dir, string expectedInstallDir, string context)
        {
            if (!Directory.Exists(dir) || IsReparsePoint(dir))
            {
                throw new PackagingException(context + ": directory is missing or a reparse point: " + dir);
            }
            try
            {
                LoadOwnedManifest(dir, expectedInstallDir);
            }
            catch (PackagingException error)
            {
                throw new PackagingException(context + ": " + error.Message);
            }
            catch (Exception error)
            {
                throw new PackagingException(context + ": " + error.Message);
            }
        }

        public static bool IsOwnedInstall(string dir, string expectedInstallDir)
        {
            if (!Directory.Exists(dir) || IsReparsePoint(dir))
            {
                return false;
            }
            try
            {
                LoadOwnedManifest(dir, expectedInstallDir);
                return true;
            }
            catch
            {
                return false;
            }
        }

        public static void CheckRequiredFiles(string dir, bool requireUninstaller)
        {
            string[] required = new string[]
            {
                "anvil-desktop.exe",
                "server/runtime/bun.exe",
                "server/app/launcher.js",
                "server/app/index.js",
                "server/app/pyodide-worker.ts",
                "server/app/pyodide.asm.mjs",
                "server/app/pyodide.asm.wasm",
                "server/app/python_stdlib.zip",
                "server/app/pyodide-lock.json",
                "server/web/index.html",
                "server/web/fonts/openmono-1.001/OFL.txt",
                "LICENSE",
                "THIRD_PARTY_NOTICES.txt",
                "README.txt",
                "manifest.json"
            };
            List<string> all = new List<string>(required);
            if (requireUninstaller)
            {
                all.Add("Uninstall.exe");
            }
            foreach (string relative in all)
            {
                string path = Path.Combine(dir, relative.Replace('/', Path.DirectorySeparatorChar));
                if (IsReparsePoint(path))
                {
                    throw new PackagingException("Package required file is a reparse point: " + relative);
                }
                FileInfo info = new FileInfo(path);
                if (!info.Exists || info.Length == 0)
                {
                    throw new PackagingException("Package is incomplete: missing " + relative);
                }
            }
            string skillsDir = Path.Combine(dir, "server", "skills");
            if (!Directory.Exists(skillsDir) || IsReparsePoint(skillsDir) || Directory.GetFiles(skillsDir, "SKILL.md", SearchOption.AllDirectories).Length == 0)
            {
                throw new PackagingException("Package is incomplete: missing bundled skills.");
            }
        }

        public static int CountFiles(string dir)
        {
            return Directory.GetFiles(dir, "*", SearchOption.AllDirectories).Length;
        }

        public static long TotalBytes(string dir)
        {
            long total = 0;
            foreach (string file in Directory.GetFiles(dir, "*", SearchOption.AllDirectories))
            {
                total += new FileInfo(file).Length;
            }
            return total;
        }

        static void DeleteFileEntry(string path)
        {
            if (!File.Exists(path))
            {
                return;
            }
            FileAttributes attributes = File.GetAttributes(path);
            if ((attributes & FileAttributes.ReparsePoint) != 0)
            {
                throw new PackagingException("Refusing to delete a file reparse point: " + path);
            }
            if ((attributes & FileAttributes.ReadOnly) != 0)
            {
                File.SetAttributes(path, attributes & ~FileAttributes.ReadOnly);
            }
            File.Delete(path);
        }

        static void DeleteTree(string dir)
        {
            foreach (string entry in Directory.GetFileSystemEntries(dir))
            {
                FileAttributes attributes = File.GetAttributes(entry);
                if ((attributes & FileAttributes.ReparsePoint) != 0)
                {
                    throw new PackagingException("Refusing to traverse a reparse point: " + entry);
                }
                if ((attributes & FileAttributes.Directory) != 0)
                {
                    DeleteTree(entry);
                    if ((File.GetAttributes(entry) & FileAttributes.ReadOnly) != 0)
                    {
                        File.SetAttributes(entry, File.GetAttributes(entry) & ~FileAttributes.ReadOnly);
                    }
                    Directory.Delete(entry, false);
                }
                else
                {
                    if ((attributes & FileAttributes.ReadOnly) != 0)
                    {
                        File.SetAttributes(entry, attributes & ~FileAttributes.ReadOnly);
                    }
                    File.Delete(entry);
                }
            }
        }

        static void AddParentDirectories(HashSet<string> directories, string relative)
        {
            int split = relative.LastIndexOf('/');
            while (split > 0)
            {
                string prefix = relative.Substring(0, split);
                if (!directories.Add(prefix.ToLowerInvariant()))
                {
                    break;
                }
                split = prefix.LastIndexOf('/');
            }
        }

        static OwnedDeletionPlan BuildOwnedDeletionPlan(string target, string expectedInstallDir, bool requireCompleteRemoval)
        {
            string fullTarget = NormalizePathForCompare(target);
            if (!Directory.Exists(fullTarget))
            {
                throw new PackagingException("Anvil Desktop directory does not exist: " + fullTarget);
            }
            EnsureNoReparseTraversal(fullTarget);
            EnsureNoReparseTree(fullTarget);
            OwnedManifest manifest = LoadOwnedManifest(fullTarget, expectedInstallDir);
            OwnedDeletionPlan plan = new OwnedDeletionPlan();
            plan.Root = fullTarget;
            HashSet<string> allowedFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            HashSet<string> allowedDirectories = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            HashSet<string> actualFiles = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
            HashSet<string> actualDirectories = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

            WalkRelativeEntries(fullTarget, fullTarget, actualFiles, actualDirectories);

            foreach (ManifestFileEntry entry in manifest.Entries)
            {
                string relative = entry.RelativePath;
                allowedFiles.Add(relative);
                AddParentDirectories(allowedDirectories, relative);
                string filePath = Path.Combine(fullTarget, relative.Replace('/', Path.DirectorySeparatorChar));
                if (Directory.Exists(filePath))
                {
                    throw new PackagingException("Package manifest path is a directory instead of a file: " + relative);
                }
                if (!File.Exists(filePath))
                {
                    if (requireCompleteRemoval)
                    {
                        throw new PackagingException("Refusing to remove or replace directory missing package file " + relative + " in " + fullTarget);
                    }
                    continue;
                }
                if (!actualFiles.Contains(relative))
                {
                    throw new PackagingException("Could not verify package path: " + relative);
                }
                long length = new FileInfo(filePath).Length;
                if (length != entry.Bytes || !string.Equals(Sha256File(filePath), entry.Sha256, StringComparison.OrdinalIgnoreCase))
                {
                    plan.Preserved.Add(relative + " (modified package file)");
                    continue;
                }
                plan.DeleteFiles.Add(filePath);
            }

            string manifestPath = Path.Combine(fullTarget, ManifestFileName);
            string markerPath = MarkerPath(fullTarget);
            if (!File.Exists(manifestPath) || IsReparsePoint(manifestPath))
            {
                throw new PackagingException("Ownership metadata manifest.json is missing or invalid in " + fullTarget);
            }
            if (!File.Exists(markerPath) || IsReparsePoint(markerPath))
            {
                throw new PackagingException("Ownership metadata " + MarkerFileName + " is missing or invalid in " + fullTarget);
            }
            allowedFiles.Add(ManifestFileName);
            allowedFiles.Add(MarkerFileName);
            plan.DeleteFiles.Add(manifestPath);
            plan.DeleteFiles.Add(markerPath);

            foreach (string relative in actualFiles)
            {
                if (!allowedFiles.Contains(relative))
                {
                    plan.Preserved.Add(relative + " (unrelated file)");
                }
            }
            foreach (string relative in actualDirectories)
            {
                if (!allowedDirectories.Contains(relative))
                {
                    plan.Preserved.Add(relative + "/ (unrelated directory)");
                }
            }

            if (requireCompleteRemoval && plan.Preserved.Count > 0)
            {
                plan.Preserved.Sort(StringComparer.OrdinalIgnoreCase);
                int shown = Math.Min(plan.Preserved.Count, 5);
                string sample = string.Join(", ", plan.Preserved.GetRange(0, Math.Min(shown, plan.Preserved.Count)).ToArray());
                if (plan.Preserved.Count > shown)
                {
                    sample += ", ...";
                }
                throw new PackagingException("Refusing to remove or replace directory containing unrelated or modified files in " + fullTarget + ": " + sample);
            }

            List<string> directoryList = new List<string>();
            foreach (string relative in allowedDirectories)
            {
                string fullDir = Path.Combine(fullTarget, relative.Replace('/', Path.DirectorySeparatorChar));
                if (Directory.Exists(fullDir))
                {
                    directoryList.Add(fullDir);
                }
            }
            directoryList.Sort(delegate(string left, string right)
            {
                int leftDepth = left.Length - left.Replace(Path.DirectorySeparatorChar.ToString(), "").Length;
                int rightDepth = right.Length - right.Replace(Path.DirectorySeparatorChar.ToString(), "").Length;
                int depth = rightDepth.CompareTo(leftDepth);
                if (depth != 0)
                {
                    return depth;
                }
                return string.Compare(left, right, StringComparison.OrdinalIgnoreCase);
            });
            plan.RemoveDirectories = directoryList;
            return plan;
        }

        static void WalkRelativeEntries(string baseDir, string dir, HashSet<string> files, HashSet<string> directories)
        {
            foreach (string entry in Directory.GetFileSystemEntries(dir))
            {
                FileAttributes attributes = File.GetAttributes(entry);
                if ((attributes & FileAttributes.ReparsePoint) != 0)
                {
                    throw new PackagingException("Refusing a directory tree containing a reparse point: " + entry);
                }
                string relative = entry.Substring(baseDir.Length).TrimStart(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar).Replace(Path.DirectorySeparatorChar, '/');
                if ((attributes & FileAttributes.Directory) != 0)
                {
                    directories.Add(relative);
                    WalkRelativeEntries(baseDir, entry, files, directories);
                }
                else
                {
                    files.Add(relative);
                }
            }
        }

        static void EnsureFilesDeletable(OwnedDeletionPlan plan)
        {
            foreach (string path in plan.DeleteFiles)
            {
                if (!File.Exists(path))
                {
                    continue;
                }
                try
                {
                    using (FileStream stream = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.None))
                    {
                        // Opening with no sharing verifies no other process locks the file before any mutation.
                    }
                }
                catch (Exception error)
                {
                    throw new PackagingException("Cannot remove package file because it is in use or inaccessible: " + path + " (" + error.Message + ")");
                }
            }
        }

        static void ExecuteOwnedDeletionPlan(OwnedDeletionPlan plan)
        {
            EnsureFilesDeletable(plan);
            foreach (string path in plan.DeleteFiles)
            {
                DeleteFileEntry(path);
            }
            foreach (string directory in plan.RemoveDirectories)
            {
                if (!Directory.Exists(directory))
                {
                    continue;
                }
                if (IsReparsePoint(directory))
                {
                    throw new PackagingException("Refusing to remove a directory reparse point: " + directory);
                }
                if (Directory.GetFileSystemEntries(directory).Length == 0)
                {
                    FileAttributes attributes = File.GetAttributes(directory);
                    if ((attributes & FileAttributes.ReadOnly) != 0)
                    {
                        File.SetAttributes(directory, attributes & ~FileAttributes.ReadOnly);
                    }
                    Directory.Delete(directory, false);
                }
            }
            if (Directory.Exists(plan.Root) && Directory.GetFileSystemEntries(plan.Root).Length == 0)
            {
                FileAttributes attributes = File.GetAttributes(plan.Root);
                if ((attributes & FileAttributes.ReadOnly) != 0)
                {
                    File.SetAttributes(plan.Root, attributes & ~FileAttributes.ReadOnly);
                }
                Directory.Delete(plan.Root, false);
            }
        }

        public static bool SafeDeleteOwnedDirectory(string dir, string expectedInstallDir)
        {
            string target = NormalizeInstallDir(dir);
            if (!Directory.Exists(target))
            {
                return true;
            }
            OwnedDeletionPlan plan = BuildOwnedDeletionPlan(target, expectedInstallDir, false);
            ExecuteOwnedDeletionPlan(plan);
            if (plan.Preserved.Count > 0)
            {
                plan.Preserved.Sort(StringComparer.OrdinalIgnoreCase);
                Log("Preserved " + plan.Preserved.Count + " unrelated or modified item(s) in " + target + ": " + string.Join(", ", plan.Preserved.ToArray()));
            }
            return !Directory.Exists(target);
        }

        static bool HasDisposablePrefix(string leaf)
        {
            foreach (string prefix in DisposablePrefixes)
            {
                if (leaf.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                {
                    return true;
                }
            }
            return false;
        }

        static void DeleteDisposableTree(string dir, string expectedParent)
        {
            if (string.IsNullOrEmpty(dir))
            {
                return;
            }
            string full = NormalizePathForCompare(dir);
            string parent = NormalizePathForCompare(expectedParent);
            string actualParent;
            try
            {
                actualParent = NormalizePathForCompare(Path.GetDirectoryName(full));
            }
            catch (Exception error)
            {
                throw new PackagingException("Refusing to clean up invalid temporary path " + full + ": " + error.Message);
            }
            if (!string.Equals(actualParent, parent, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Refusing to recursively clean up a path outside the expected install parent: " + full);
            }
            string leaf = Path.GetFileName(full);
            if (!HasDisposablePrefix(leaf))
            {
                throw new PackagingException("Refusing to recursively clean up a path that is not a known installer temporary directory: " + full);
            }
            EnsureNoReparseTraversal(full);
            if (!Directory.Exists(full))
            {
                return;
            }
            EnsureNoReparseTree(full);
            DeleteTree(full);
            FileAttributes attributes = File.GetAttributes(full);
            if ((attributes & FileAttributes.ReadOnly) != 0)
            {
                File.SetAttributes(full, attributes & ~FileAttributes.ReadOnly);
            }
            Directory.Delete(full, false);
        }

        static void DeleteDisposableDirectoryQuietly(string dir, string expectedParent)
        {
            try
            {
                DeleteDisposableTree(dir, expectedParent);
            }
            catch (Exception error)
            {
                Log("Warning: could not remove temporary directory " + dir + ": " + error.Message + " (preserved)");
            }
        }

        static void ReadExact(Stream stream, byte[] buffer, int count)
        {
            int offset = 0;
            while (offset < count)
            {
                int read = stream.Read(buffer, offset, count - offset);
                if (read <= 0)
                {
                    throw new PackagingException("Installer payload footer is truncated.");
                }
                offset += read;
            }
        }

        static bool BytesEqual(byte[] left, byte[] right)
        {
            if (left.Length != right.Length)
            {
                return false;
            }
            for (int i = 0; i < left.Length; i++)
            {
                if (left[i] != right[i])
                {
                    return false;
                }
            }
            return true;
        }

        public static string ExtractEmbeddedPayloadToTemp(string exePath)
        {
            string tempZip = Path.Combine(Path.GetTempPath(), "anvil-payload-" + Guid.NewGuid().ToString("N") + ".zip");
            bool completed = false;
            try
            {
                using (FileStream input = new FileStream(exePath, FileMode.Open, FileAccess.Read, FileShare.Read))
                {
                    long total = input.Length;
                    if (total < FooterSize)
                    {
                        throw new PackagingException("Installer executable does not contain an embedded package.");
                    }
                    byte[] footer = new byte[FooterSize];
                    input.Seek(-FooterSize, SeekOrigin.End);
                    ReadExact(input, footer, FooterSize);
                    byte[] magic = Encoding.ASCII.GetBytes(PayloadMagic);
                    for (int i = 0; i < magic.Length; i++)
                    {
                        if (footer[i] != magic[i])
                        {
                            throw new PackagingException("Installer payload marker is missing.");
                        }
                    }
                    long offset = BitConverter.ToInt64(footer, 8);
                    long length = BitConverter.ToInt64(footer, 16);
                    byte[] expectedHash = new byte[32];
                    Array.Copy(footer, 24, expectedHash, 0, 32);
                    if (offset < 0 || length <= 0 || offset + length + FooterSize != total)
                    {
                        throw new PackagingException("Installer payload bounds are invalid.");
                    }
                    input.Seek(offset, SeekOrigin.Begin);
                    using (FileStream output = new FileStream(tempZip, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    using (SHA256 sha = SHA256.Create())
                    {
                        byte[] buffer = new byte[131072];
                        long remaining = length;
                        while (remaining > 0)
                        {
                            int wanted = (int)Math.Min((long)buffer.Length, remaining);
                            int read = input.Read(buffer, 0, wanted);
                            if (read <= 0)
                            {
                                throw new PackagingException("Installer payload is truncated.");
                            }
                            output.Write(buffer, 0, read);
                            sha.TransformBlock(buffer, 0, read, null, 0);
                            remaining -= read;
                        }
                        sha.TransformFinalBlock(new byte[0], 0, 0);
                        if (!BytesEqual(sha.Hash, expectedHash))
                        {
                            throw new PackagingException("Installer payload SHA-256 verification failed.");
                        }
                    }
                }
                completed = true;
                return tempZip;
            }
            finally
            {
                if (!completed)
                {
                    try
                    {
                        if (File.Exists(tempZip))
                        {
                            File.Delete(tempZip);
                        }
                    }
                    catch
                    {
                    }
                }
            }
        }

        public static void ExtractPayloadZip(string zipPath, string stagingDir)
        {
            string stagingFull = Path.GetFullPath(stagingDir).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar);
            string prefix = stagingFull + Path.DirectorySeparatorChar;
            using (ZipArchive archive = ZipFile.OpenRead(zipPath))
            {
                foreach (ZipArchiveEntry entry in archive.Entries)
                {
                    string name = entry.FullName.Replace('\\', '/');
                    if (name.Length == 0)
                    {
                        continue;
                    }
                    if (name.StartsWith("/", StringComparison.Ordinal) || name.Contains(":"))
                    {
                        throw new PackagingException("Installer payload contains an unsafe path.");
                    }
                    bool isDirectory = name.EndsWith("/", StringComparison.Ordinal);
                    string trimmedName = isDirectory ? name.TrimEnd('/') : name;
                    string[] segments = trimmedName.Split('/');
                    foreach (string segment in segments)
                    {
                        if (segment.Length == 0 || segment == "." || segment == "..")
                        {
                            throw new PackagingException("Installer payload contains an unsafe path segment.");
                        }
                    }
                    string relative = trimmedName.Replace('/', Path.DirectorySeparatorChar);
                    string destination = Path.GetFullPath(Path.Combine(stagingFull, relative));
                    if (!destination.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                    {
                        throw new PackagingException("Installer payload escapes the staging directory.");
                    }
                    if (isDirectory)
                    {
                        Directory.CreateDirectory(destination);
                        continue;
                    }
                    string parent = Path.GetDirectoryName(destination);
                    if (!string.IsNullOrEmpty(parent))
                    {
                        Directory.CreateDirectory(parent);
                    }
                    using (Stream source = entry.Open())
                    using (FileStream output = new FileStream(destination, FileMode.CreateNew, FileAccess.Write, FileShare.None))
                    {
                        source.CopyTo(output);
                    }
                }
            }
        }

        public static string GetTempFilePath(string prefix, string extension)
        {
            return Path.Combine(Path.GetTempPath(), prefix + Guid.NewGuid().ToString("N") + extension);
        }

        public static void DeleteFileQuietly(string path)
        {
            try
            {
                if (!string.IsNullOrEmpty(path) && File.Exists(path))
                {
                    File.Delete(path);
                }
            }
            catch
            {
            }
        }

        static bool TryMoveDirectory(string source, string destination, out string error)
        {
            try
            {
                Directory.Move(source, destination);
                error = "";
                return true;
            }
            catch (Exception moveError)
            {
                error = moveError.Message;
                return false;
            }
        }

        static string JoinErrors(List<string> errors)
        {
            return string.Join("; ", errors.ToArray());
        }

        static void EnsureBackupPathValid(string backup)
        {
            ValidateAgainstDataRoots(backup);
            EnsureNoReparseTraversal(backup);
        }

        public static void InstallPackage(string rawInstallDir, bool shellIntegration, string processExePath)
        {
            string target = NormalizeInstallDir(rawInstallDir);
            string parent = Path.GetDirectoryName(target);
            if (string.IsNullOrEmpty(parent))
            {
                throw new PackagingException("The install directory has no parent folder.");
            }
            string backup = target + BackupSuffix;
            EnsureBackupPathValid(backup);
            if (File.Exists(target))
            {
                throw new PackagingException("The install path exists and is a file: " + target);
            }
            bool targetExists = Directory.Exists(target);
            bool upgrade = false;
            if (targetExists)
            {
                if (IsReparsePoint(target))
                {
                    throw new PackagingException("Refusing to install into a directory reparse point: " + target);
                }
                if (Directory.GetFileSystemEntries(target).Length > 0)
                {
                    EnsureNoReparseTree(target);
                    RequireOwnedInstall(target, target, "Refusing to overwrite an existing directory not owned by Anvil Desktop");
                    upgrade = true;
                }
            }
            bool hadBackup = false;
            if (Directory.Exists(backup) || File.Exists(backup))
            {
                if (File.Exists(backup))
                {
                    throw new PackagingException("Refusing to replace a file at the backup path: " + backup);
                }
                if (IsReparsePoint(backup))
                {
                    throw new PackagingException("Refusing to replace a backup directory reparse point: " + backup);
                }
                RequireOwnedInstall(backup, target, "Refusing to replace an unowned or invalid backup path");
                // Fail before any mutation if the existing backup contains unrelated or modified files.
                BuildOwnedDeletionPlan(backup, target, true);
                hadBackup = true;
            }
            if (shellIntegration)
            {
                ValidateShortcutDestinations(target);
            }
            try
            {
                Directory.CreateDirectory(parent);
            }
            catch (Exception error)
            {
                throw new PackagingException("Could not create the install parent directory: " + error.Message);
            }
            EnsureNoReparseTraversal(target);
            string staging = Path.Combine(parent, ".anvil-staging-" + Guid.NewGuid().ToString("N"));
            string oldTemp = Path.Combine(parent, ".anvil-old-" + Guid.NewGuid().ToString("N"));
            string oldBackupTemp = Path.Combine(parent, ".anvil-backup-old-" + Guid.NewGuid().ToString("N"));
            string newTemp = Path.Combine(parent, ".anvil-new-" + Guid.NewGuid().ToString("N"));
            string tempZip = null;
            bool stagingCreated = false;
            bool newAtTarget = false;
            try
            {
                tempZip = ExtractEmbeddedPayloadToTemp(processExePath);
                EnsureNoReparseTraversal(staging);
                Directory.CreateDirectory(staging);
                stagingCreated = true;
                ExtractPayloadZip(tempZip, staging);
                CheckRequiredFiles(staging, true);
                WriteMarker(staging, target, shellIntegration);
                if (!IsOwnedInstall(staging, target))
                {
                    throw new PackagingException("Staged package ownership metadata did not validate.");
                }
                if (upgrade)
                {
                    Directory.Move(target, oldTemp);
                    bool oldTempHoldsPrevious = true;
                    bool backupMovedToOld = false;
                    bool previousMovedToBackup = false;
                    try
                    {
                        Directory.Move(staging, target);
                        stagingCreated = false;
                        newAtTarget = true;

                        CheckRequiredFiles(target, true);
                        if (!IsOwnedInstall(target, target))
                        {
                            throw new PackagingException("Installed directory ownership marker did not validate.");
                        }
                        if (shellIntegration)
                        {
                            CreateShortcuts(target);
                        }

                        if (hadBackup)
                        {
                            Directory.Move(backup, oldBackupTemp);
                            backupMovedToOld = true;
                        }
                        Directory.Move(oldTemp, backup);
                        oldTempHoldsPrevious = false;
                        previousMovedToBackup = true;

                        if (backupMovedToOld && Directory.Exists(oldBackupTemp))
                        {
                            try
                            {
                                SafeDeleteOwnedDirectory(oldBackupTemp, target);
                                backupMovedToOld = false;
                            }
                            catch (Exception cleanupError)
                            {
                                Log("Warning: could not remove the previous rollback backup at " + oldBackupTemp + ": " + cleanupError.Message + " (preserved)");
                            }
                        }
                        Log("Installed Anvil Desktop " + BuildInfo.Version + " to " + target);
                    }
                    catch (Exception upgradeError)
                    {
                        // Failure at any point after the target was replaced must restore the prior
                        // working install and prior backup. Never delete a recovery copy if restoration fails.
                        List<string> recoveryIssues = new List<string>();
                        bool newSetAside = false;
                        if (newAtTarget)
                        {
                            string asideError;
                            if (TryMoveDirectory(target, newTemp, out asideError))
                            {
                                newAtTarget = false;
                                newSetAside = true;
                            }
                            else
                            {
                                recoveryIssues.Add("could not move the failed new installation aside from " + target + ": " + asideError);
                            }
                        }
                        if (!newAtTarget && !Directory.Exists(target))
                        {
                            string restoreError = "";
                            bool restored = false;
                            if (oldTempHoldsPrevious && Directory.Exists(oldTemp))
                            {
                                restored = TryMoveDirectory(oldTemp, target, out restoreError);
                                if (restored)
                                {
                                    oldTempHoldsPrevious = false;
                                }
                                else
                                {
                                    recoveryIssues.Add("could not restore previous installation from " + oldTemp + " to " + target + ": " + restoreError);
                                }
                            }
                            else if (previousMovedToBackup && Directory.Exists(backup))
                            {
                                restored = TryMoveDirectory(backup, target, out restoreError);
                                if (restored)
                                {
                                    previousMovedToBackup = false;
                                }
                                else
                                {
                                    recoveryIssues.Add("could not restore previous installation from " + backup + " to " + target + ": " + restoreError);
                                }
                            }
                            else if (oldTempHoldsPrevious)
                            {
                                recoveryIssues.Add("previous installation retained at " + oldTemp);
                            }
                            else if (previousMovedToBackup)
                            {
                                recoveryIssues.Add("previous installation retained at " + backup);
                            }
                        }
                        else
                        {
                            if (oldTempHoldsPrevious)
                            {
                                recoveryIssues.Add("previous installation retained at " + oldTemp + " because target " + target + " is occupied");
                            }
                            if (previousMovedToBackup)
                            {
                                recoveryIssues.Add("previous installation retained at " + backup + " because target " + target + " is occupied");
                            }
                        }
                        if (backupMovedToOld && Directory.Exists(oldBackupTemp))
                        {
                            if (!Directory.Exists(backup))
                            {
                                string restoreError;
                                if (TryMoveDirectory(oldBackupTemp, backup, out restoreError))
                                {
                                    backupMovedToOld = false;
                                }
                                else
                                {
                                    recoveryIssues.Add("could not restore previous backup from " + oldBackupTemp + " to " + backup + ": " + restoreError);
                                }
                            }
                            else
                            {
                                recoveryIssues.Add("previous backup retained at " + oldBackupTemp + " because backup path " + backup + " is occupied");
                            }
                        }
                        if (newSetAside)
                        {
                            if (!oldTempHoldsPrevious && !previousMovedToBackup && Directory.Exists(target))
                            {
                                DeleteDisposableDirectoryQuietly(newTemp, parent);
                            }
                            else
                            {
                                recoveryIssues.Add("failed new installation retained at " + newTemp);
                            }
                        }
                        if (recoveryIssues.Count > 0)
                        {
                            throw new PackagingException("Upgrade failed (" + upgradeError.Message + ") and automatic recovery was incomplete: " + JoinErrors(recoveryIssues) + ". Recovery copies were preserved.");
                        }
                        throw new PackagingException("Upgrade failed (" + upgradeError.Message + "); the previous installation and backup were restored.");
                    }
                }
                else
                {
                    if (targetExists)
                    {
                        Directory.Delete(target, false);
                    }
                    Directory.Move(staging, target);
                    stagingCreated = false;
                    newAtTarget = true;
                    try
                    {
                        CheckRequiredFiles(target, true);
                        if (!IsOwnedInstall(target, target))
                        {
                            throw new PackagingException("Installed directory ownership marker did not validate.");
                        }
                        if (shellIntegration)
                        {
                            CreateShortcuts(target);
                        }
                    }
                    catch
                    {
                        try
                        {
                            if (SafeDeleteOwnedDirectory(target, target))
                            {
                                newAtTarget = false;
                            }
                            else
                            {
                                Log("Warning: failed new installation was partially retained at " + target);
                            }
                        }
                        catch (Exception cleanupError)
                        {
                            Log("Warning: failed new installation could not be cleaned up at " + target + ": " + cleanupError.Message);
                        }
                        throw;
                    }
                    Log("Installed Anvil Desktop " + BuildInfo.Version + " to " + target);
                }
            }
            finally
            {
                DeleteFileQuietly(tempZip);
                if (stagingCreated)
                {
                    DeleteDisposableDirectoryQuietly(staging, parent);
                }
            }
        }

        public static void RollbackPackage(string rawInstallDir)
        {
            string target = NormalizeInstallDir(rawInstallDir);
            string parent = Path.GetDirectoryName(target);
            if (string.IsNullOrEmpty(parent))
            {
                throw new PackagingException("The install directory has no parent folder.");
            }
            string backup = target + BackupSuffix;
            EnsureBackupPathValid(backup);
            if (!Directory.Exists(target))
            {
                throw new PackagingException("No owned Anvil Desktop installation exists at " + target);
            }
            RequireOwnedInstall(target, target, "No owned Anvil Desktop installation exists at " + target);
            EnsureNoReparseTree(target);
            if (!Directory.Exists(backup))
            {
                throw new PackagingException("No owned previous version is available to roll back to.");
            }
            RequireOwnedInstall(backup, target, "No owned previous version is available to roll back to");
            EnsureNoReparseTree(backup);
            CheckRequiredFiles(backup, true);
            string currentTemp = Path.Combine(parent, ".anvil-rollback-" + Guid.NewGuid().ToString("N"));
            EnsureNoReparseTraversal(currentTemp);
            try
            {
                Directory.Move(target, currentTemp);
            }
            catch (Exception moveError)
            {
                throw new PackagingException("Could not begin rollback because the current installation could not be moved aside: " + moveError.Message);
            }
            bool backupAtTarget = false;
            try
            {
                try
                {
                    Directory.Move(backup, target);
                    backupAtTarget = true;
                }
                catch (Exception swapError)
                {
                    string restoreError;
                    if (TryMoveDirectory(currentTemp, target, out restoreError))
                    {
                        throw new PackagingException("Rollback failed while restoring the previous version (" + swapError.Message + "); the current installation was restored at " + target + ".");
                    }
                    throw new PackagingException("Rollback failed while restoring the previous version (" + swapError.Message + ") and could not restore the current installation from " + currentTemp + " to " + target + ": " + restoreError + ". The current installation was preserved at " + currentTemp + " and the previous version remains at " + backup + ".");
                }

                try
                {
                    CheckRequiredFiles(target, true);
                    if (!IsOwnedInstall(target, target))
                    {
                        throw new PackagingException("Rolled-back directory ownership marker did not validate.");
                    }
                }
                catch (Exception verifyError)
                {
                    List<string> restoreIssues = new List<string>();
                    string error;
                    if (TryMoveDirectory(target, backup, out error))
                    {
                        backupAtTarget = false;
                    }
                    else
                    {
                        restoreIssues.Add("could not move previous version back to " + backup + ": " + error);
                    }
                    if (backupAtTarget == false && Directory.Exists(backup) && !Directory.Exists(target))
                    {
                        // backup was restored; now return the current installation to the target path.
                        if (!TryMoveDirectory(currentTemp, target, out error))
                        {
                            restoreIssues.Add("could not move current installation from " + currentTemp + " to " + target + ": " + error);
                        }
                    }
                    else if (backupAtTarget)
                    {
                        restoreIssues.Add("previous version remains at " + target);
                    }
                    if (restoreIssues.Count > 0)
                    {
                        throw new PackagingException("Rollback verification failed (" + verifyError.Message + ") and automatic restoration was incomplete: " + JoinErrors(restoreIssues) + ". Recovery copies were preserved.");
                    }
                    throw new PackagingException("Rollback verification failed (" + verifyError.Message + "); the previous installation and backup were restored.");
                }

                try
                {
                    Directory.Move(currentTemp, backup);
                }
                catch (Exception rotateError)
                {
                    List<string> restoreIssues = new List<string>();
                    string error;
                    if (!Directory.Exists(backup))
                    {
                        if (TryMoveDirectory(target, backup, out error))
                        {
                            backupAtTarget = false;
                        }
                        else
                        {
                            restoreIssues.Add("could not restore previous backup from " + target + " to " + backup + ": " + error);
                        }
                    }
                    else
                    {
                        restoreIssues.Add("backup path " + backup + " is occupied");
                    }
                    if (backupAtTarget == false && !Directory.Exists(target) && Directory.Exists(currentTemp))
                    {
                        // If Move(currentTemp, target) succeeds, restore is complete; otherwise retain the recovery copy.
                        if (!TryMoveDirectory(currentTemp, target, out error))
                        {
                            restoreIssues.Add("could not restore current installation from " + currentTemp + " to " + target + ": " + error);
                        }
                    }
                    else if (backupAtTarget)
                    {
                        restoreIssues.Add("previous backup remains at " + target);
                    }
                    else if (Directory.Exists(currentTemp))
                    {
                        restoreIssues.Add("current installation retained at " + currentTemp);
                    }
                    if (restoreIssues.Count > 0)
                    {
                        throw new PackagingException("Rollback could not retain the replaced version as the backup (" + rotateError.Message + ") and automatic restoration was incomplete: " + JoinErrors(restoreIssues) + ". Recovery copies were preserved.");
                    }
                    throw new PackagingException("Rollback could not retain the replaced version as the backup (" + rotateError.Message + "); the previous installation and backup were restored.");
                }
                Log("Rolled back Anvil Desktop at " + target);
            }
            catch
            {
                // Never delete currentTemp here: it is the only recovery copy when a rename fails.
                throw;
            }
        }

        public static void UninstallPackage(string rawInstallDir, bool noShellIntegration)
        {
            string target = NormalizeInstallDir(rawInstallDir);
            if (!Directory.Exists(target))
            {
                throw new PackagingException("Anvil Desktop is not installed at " + target);
            }
            if (IsReparsePoint(target))
            {
                throw new PackagingException("Refusing to remove a directory reparse point: " + target);
            }
            RequireOwnedInstall(target, target, "Refusing to remove a directory not owned by Anvil Desktop");
            string backup = target + BackupSuffix;
            EnsureBackupPathValid(backup);
            bool backupExists = false;
            if (Directory.Exists(backup) || File.Exists(backup))
            {
                if (File.Exists(backup) || IsReparsePoint(backup))
                {
                    throw new PackagingException("Refusing to remove an unowned or invalid backup path: " + backup);
                }
                RequireOwnedInstall(backup, target, "Refusing to remove an unowned backup path");
                backupExists = true;
            }
            // Build and verify deletion plans for the entire uninstall before any mutation.
            OwnedDeletionPlan targetPlan = BuildOwnedDeletionPlan(target, target, false);
            OwnedDeletionPlan backupPlan = null;
            if (backupExists)
            {
                backupPlan = BuildOwnedDeletionPlan(backup, target, false);
            }
            EnsureFilesDeletable(targetPlan);
            if (backupPlan != null)
            {
                EnsureFilesDeletable(backupPlan);
            }
            if (!noShellIntegration)
            {
                RemoveShortcuts(target);
            }
            ExecuteOwnedDeletionPlan(targetPlan);
            if (targetPlan.Preserved.Count > 0)
            {
                targetPlan.Preserved.Sort(StringComparer.OrdinalIgnoreCase);
                Log("Preserved " + targetPlan.Preserved.Count + " unrelated or modified item(s) in " + target + ": " + string.Join(", ", targetPlan.Preserved.ToArray()));
            }
            if (backupPlan != null && Directory.Exists(backup))
            {
                ExecuteOwnedDeletionPlan(backupPlan);
                if (backupPlan.Preserved.Count > 0)
                {
                    backupPlan.Preserved.Sort(StringComparer.OrdinalIgnoreCase);
                    Log("Preserved " + backupPlan.Preserved.Count + " unrelated or modified item(s) in " + backup + ": " + string.Join(", ", backupPlan.Preserved.ToArray()));
                }
            }
            Log("Uninstalled Anvil Desktop from " + target + " (user data was not modified).");
        }

        static string ProgramsBase()
        {
            string overridePath = Environment.GetEnvironmentVariable("ANVIL_INSTALLER_PROGRAMS_DIR");
            if (!string.IsNullOrEmpty(overridePath))
            {
                return Path.GetFullPath(overridePath);
            }
            return Environment.GetFolderPath(Environment.SpecialFolder.Programs);
        }

        static string DesktopBase()
        {
            string overridePath = Environment.GetEnvironmentVariable("ANVIL_INSTALLER_DESKTOP_DIR");
            if (!string.IsNullOrEmpty(overridePath))
            {
                return Path.GetFullPath(overridePath);
            }
            return Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
        }

        static void CreateShortcut(string lnkPath, string targetPath, string workingDir, string description, string iconLocation)
        {
            string dir = Path.GetDirectoryName(lnkPath);
            if (!Directory.Exists(dir))
            {
                Directory.CreateDirectory(dir);
            }
            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null)
            {
                throw new PackagingException("WScript.Shell is unavailable; cannot create shortcuts.");
            }
            object shell = null;
            object shortcut = null;
            try
            {
                shell = Activator.CreateInstance(shellType);
                shortcut = shellType.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, shell, new object[] { lnkPath });
                Type shortcutType = shortcut.GetType();
                shortcutType.InvokeMember("TargetPath", BindingFlags.SetProperty, null, shortcut, new object[] { targetPath });
                shortcutType.InvokeMember("WorkingDirectory", BindingFlags.SetProperty, null, shortcut, new object[] { workingDir });
                shortcutType.InvokeMember("Description", BindingFlags.SetProperty, null, shortcut, new object[] { description });
                shortcutType.InvokeMember("IconLocation", BindingFlags.SetProperty, null, shortcut, new object[] { iconLocation });
                shortcutType.InvokeMember("Save", BindingFlags.InvokeMethod, null, shortcut, new object[0]);
            }
            catch (Exception error)
            {
                throw new PackagingException("Could not create shortcut " + lnkPath + ": " + error.Message);
            }
            finally
            {
                if (shortcut != null && Marshal.IsComObject(shortcut))
                {
                    Marshal.FinalReleaseComObject(shortcut);
                }
                if (shell != null && Marshal.IsComObject(shell))
                {
                    Marshal.FinalReleaseComObject(shell);
                }
            }
        }

        static string ReadShortcutTarget(string lnkPath)
        {
            Type shellType = Type.GetTypeFromProgID("WScript.Shell");
            if (shellType == null)
            {
                return "";
            }
            object shell = null;
            object shortcut = null;
            try
            {
                shell = Activator.CreateInstance(shellType);
                shortcut = shellType.InvokeMember("CreateShortcut", BindingFlags.InvokeMethod, null, shell, new object[] { lnkPath });
                object target = shortcut.GetType().InvokeMember("TargetPath", BindingFlags.GetProperty, null, shortcut, new object[0]);
                return target == null ? "" : Convert.ToString(target);
            }
            catch
            {
                return "";
            }
            finally
            {
                if (shortcut != null && Marshal.IsComObject(shortcut))
                {
                    Marshal.FinalReleaseComObject(shortcut);
                }
                if (shell != null && Marshal.IsComObject(shell))
                {
                    Marshal.FinalReleaseComObject(shell);
                }
            }
        }

        static void ValidateShortcutSlot(string lnkPath, string expectedTarget)
        {
            if (Directory.Exists(lnkPath) || IsReparsePoint(lnkPath))
            {
                throw new PackagingException("Refusing to overwrite a directory or reparse point at shortcut path: " + lnkPath);
            }
            if (!File.Exists(lnkPath))
            {
                return;
            }
            string actualTarget = ReadShortcutTarget(lnkPath);
            if (string.IsNullOrEmpty(actualTarget))
            {
                throw new PackagingException("Refusing to overwrite an unrecognized existing shortcut: " + lnkPath);
            }
            string expected;
            string actual;
            try
            {
                expected = NormalizePathForCompare(expectedTarget);
                actual = NormalizePathForCompare(actualTarget);
            }
            catch
            {
                throw new PackagingException("Refusing to overwrite an existing shortcut with an invalid target: " + lnkPath);
            }
            if (!string.Equals(actual, expected, StringComparison.OrdinalIgnoreCase))
            {
                throw new PackagingException("Refusing to overwrite an unrelated existing shortcut " + lnkPath + " (targets " + actual + ").");
            }
        }

        static void ValidateShortcutDestinations(string target)
        {
            string appExe = Path.Combine(target, "anvil-desktop.exe");
            string uninstallExe = Path.Combine(target, "Uninstall.exe");
            string startMenuDir = Path.Combine(ProgramsBase(), "Anvil Desktop");
            string desktopDir = DesktopBase();
            if (IsReparsePoint(startMenuDir) || IsReparsePoint(desktopDir))
            {
                throw new PackagingException("Refusing to create shortcuts under a reparse point.");
            }
            if (File.Exists(startMenuDir))
            {
                throw new PackagingException("Cannot create the Anvil Desktop Start Menu folder because a file exists at " + startMenuDir);
            }
            ValidateShortcutSlot(Path.Combine(startMenuDir, "Anvil Desktop.lnk"), appExe);
            ValidateShortcutSlot(Path.Combine(startMenuDir, "Uninstall Anvil Desktop.lnk"), uninstallExe);
            ValidateShortcutSlot(Path.Combine(desktopDir, "Anvil Desktop.lnk"), appExe);
        }

        public static void CreateShortcuts(string target)
        {
            ValidateShortcutDestinations(target);
            string appExe = Path.Combine(target, "anvil-desktop.exe");
            string uninstallExe = Path.Combine(target, "Uninstall.exe");
            string startMenuDir = Path.Combine(ProgramsBase(), "Anvil Desktop");
            CreateShortcut(Path.Combine(startMenuDir, "Anvil Desktop.lnk"), appExe, target, "Launch Anvil Desktop", appExe + ",0");
            CreateShortcut(Path.Combine(startMenuDir, "Uninstall Anvil Desktop.lnk"), uninstallExe, target, "Uninstall Anvil Desktop", uninstallExe + ",0");
            string desktopLnk = Path.Combine(DesktopBase(), "Anvil Desktop.lnk");
            CreateShortcut(desktopLnk, appExe, target, "Launch Anvil Desktop", appExe + ",0");
        }

        static void RemoveShortcutIfOwned(string lnkPath, string expectedTarget)
        {
            if (!File.Exists(lnkPath))
            {
                return;
            }
            if (IsReparsePoint(lnkPath))
            {
                Log("Warning: left shortcut reparse point untouched: " + lnkPath);
                return;
            }
            string actualTarget = ReadShortcutTarget(lnkPath);
            if (string.IsNullOrEmpty(actualTarget))
            {
                Log("Warning: left unrecognized shortcut untouched: " + lnkPath);
                return;
            }
            try
            {
                string expected = NormalizePathForCompare(expectedTarget);
                string actual = NormalizePathForCompare(actualTarget);
                if (!string.Equals(actual, expected, StringComparison.OrdinalIgnoreCase))
                {
                    Log("Warning: left unrelated shortcut untouched: " + lnkPath);
                    return;
                }
                File.Delete(lnkPath);
            }
            catch (Exception error)
            {
                Log("Warning: could not remove owned shortcut " + lnkPath + ": " + error.Message);
            }
        }

        public static void RemoveShortcuts(string target)
        {
            string appExe = Path.Combine(target, "anvil-desktop.exe");
            string uninstallExe = Path.Combine(target, "Uninstall.exe");
            string startMenuDir = Path.Combine(ProgramsBase(), "Anvil Desktop");
            RemoveShortcutIfOwned(Path.Combine(startMenuDir, "Anvil Desktop.lnk"), appExe);
            RemoveShortcutIfOwned(Path.Combine(startMenuDir, "Uninstall Anvil Desktop.lnk"), uninstallExe);
            try
            {
                if (Directory.Exists(startMenuDir) && !IsReparsePoint(startMenuDir) && Directory.GetFileSystemEntries(startMenuDir).Length == 0)
                {
                    Directory.Delete(startMenuDir, false);
                }
            }
            catch (Exception error)
            {
                Log("Warning: could not remove the empty Anvil Desktop Start Menu folder: " + error.Message);
            }
            RemoveShortcutIfOwned(Path.Combine(DesktopBase(), "Anvil Desktop.lnk"), appExe);
        }

        public static void LaunchInstalled(string rawInstallDir)
        {
            string target = NormalizeInstallDir(rawInstallDir);
            string appExe = Path.Combine(target, "anvil-desktop.exe");
            if (!File.Exists(appExe))
            {
                throw new PackagingException("Installed executable not found: " + appExe);
            }
            ProcessStartInfo info = new ProcessStartInfo(appExe, "");
            info.WorkingDirectory = target;
            info.UseShellExecute = false;
            Process.Start(info);
        }
    }
}
