package android.app;

import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;

public class Activity extends Context {
    public ComponentName getComponentName() { return null; }
    public int getTaskId() { return -1; }
    public void startActivity(Intent intent) {}
    public void finish() {}
    public boolean isTaskRoot() { return true; }
    public boolean setTranslucent(boolean translucent) { return false; }
    public boolean isFinishing() { return false; }
    public android.window.OnBackInvokedDispatcher getOnBackInvokedDispatcher() { return null; }
}
