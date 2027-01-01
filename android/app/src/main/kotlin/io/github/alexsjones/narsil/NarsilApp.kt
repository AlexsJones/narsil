package io.github.alexsjones.narsil

import android.app.Application
import io.github.alexsjones.narsil.core.Client
import io.github.alexsjones.narsil.core.Desk
import io.github.alexsjones.narsil.core.Paired
import io.github.alexsjones.narsil.core.PairingLink
import io.github.alexsjones.narsil.core.pair
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch

/** What outlives a screen being turned: the computer this phone is paired with, and the line to it. */
class NarsilApp : Application() {
    private val scope = CoroutineScope(Dispatchers.Main.immediate + SupervisorJob())
    private lateinit var vault: Vault
    private var desked: CoroutineScope? = null
    private var leaving: Job? = null
    private var inFront = false

    private val _desk = MutableStateFlow<At?>(null)
    /** Null while no computer is paired. */
    val desk: StateFlow<At?> = _desk.asStateFlow()

    class At(val paired: Paired, val desk: Desk)

    override fun onCreate() {
        super.onCreate()
        vault = Vault(this)
        vault.read()?.let(::sit)
    }

    private fun sit(paired: Paired) {
        desked?.cancel()
        val own = CoroutineScope(scope.coroutineContext + SupervisorJob())
        desked = own
        val desk = Desk(own, Client(OkDialer, paired))
        _desk.value = At(paired, desk)
        if (inFront) desk.start()
    }

    suspend fun pairWith(link: PairingLink, name: String) {
        val paired = pair(OkDialer, link, name)
        vault.keep(paired)
        sit(paired)
    }

    /** Forget the computer. It still knows this phone, until told to forget it there. */
    fun unpair() {
        vault.clear()
        desked?.cancel()
        desked = null
        _desk.value = null
    }

    fun cameToFront() {
        inFront = true
        leaving?.cancel()
        _desk.value?.desk?.start()
    }

    /** The line is kept for a moment, for a look at another app and back. */
    fun wentAway() {
        inFront = false
        leaving = scope.launch {
            delay(30_000)
            _desk.value?.desk?.stop()
        }
    }
}
