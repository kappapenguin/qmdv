package dev.qmdv.app

import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.TextView
import androidx.core.view.GravityCompat
import androidx.drawerlayout.widget.DrawerLayout
import androidx.test.core.app.ActivityScenario
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows
import org.robolectric.annotation.Config

/** The activity shell (toolbar / tabs / search bar / drawer) on the JVM. */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class MainActivityTest {

    @Test
    fun activityLaunchesWithTheWelcomeTabAndChrome() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val toolbar = activity.findViewById<View>(R.id.toolbar)
                assertNotNull(toolbar)
                assertNotNull(activity.findViewById<View>(R.id.webView))
                val tabBar = activity.findViewById<ViewGroup>(R.id.tabBar)
                assertTrue("welcome tab missing", tabBar.childCount > 0)
                // The search bar starts closed.
                assertEquals(
                    View.GONE,
                    activity.findViewById<View>(R.id.searchBar).visibility
                )
                assertNotNull(activity.findViewById<EditText>(R.id.searchInput))
                assertNotNull(activity.findViewById<TextView>(R.id.searchCount))
            }
        }
    }

    @Test
    fun searchBarIsTheLastChildOfMainContentForBottomPlacement() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val mainContent = activity.findViewById<ViewGroup>(R.id.mainContent)
                val searchBar = activity.findViewById<View>(R.id.searchBar)
                assertTrue("mainContent has no children", mainContent.childCount > 0)
                assertEquals(
                    "search bar must sit at the bottom of the phone layout",
                    searchBar,
                    mainContent.getChildAt(mainContent.childCount - 1)
                )
            }
        }
    }

    @Test
    fun drawerOpensAndCloses() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val drawer = activity.findViewById<DrawerLayout>(R.id.drawerLayout)
                assertNotNull(drawer)
                assertFalse(drawer.isDrawerOpen(GravityCompat.START))
                activity.runOnUiThread { drawer.openDrawer(GravityCompat.START, false) }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertTrue(drawer.isDrawerOpen(GravityCompat.START))
                activity.runOnUiThread { drawer.closeDrawer(GravityCompat.START, false) }
                Shadows.shadowOf(Looper.getMainLooper()).idle()
                assertFalse(drawer.isDrawerOpen(GravityCompat.START))
            }
        }
    }
}
