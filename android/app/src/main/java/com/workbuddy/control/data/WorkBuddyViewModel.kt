package com.workbuddy.control.data

import android.app.Application
import androidx.lifecycle.AndroidViewModel

class WorkBuddyViewModel(application: Application) : AndroidViewModel(application) {
    val repository = WorkBuddyRepository(
        context = application,
        preferences = AppPreferences(application),
    )

    override fun onCleared() {
        repository.close()
        super.onCleared()
    }
}
