package android.app;

import java.util.ArrayList;
import java.util.List;

public class ActivityManager {
    public final List<AppTask> tasks = new ArrayList<>();
    public List<AppTask> getAppTasks() { return tasks; }

    public static class RecentTaskInfo { public int id; }

    public static class AppTask {
        public final RecentTaskInfo info = new RecentTaskInfo();
        public int moved;
        public AppTask(int id) { info.id = id; }
        public RecentTaskInfo getTaskInfo() { return info; }
        public void moveToFront() { moved++; }
    }
}
