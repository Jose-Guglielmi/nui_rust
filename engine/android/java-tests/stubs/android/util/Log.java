package android.util;

public class Log {
    public static final java.util.List<String> LINES = new java.util.ArrayList<>();
    public static int i(String tag, String text) { LINES.add(text); return 0; }
    public static int w(String tag, String text) { LINES.add(text); return 0; }
    public static int w(String tag, String text, Throwable error) { LINES.add(text); return 0; }
}
