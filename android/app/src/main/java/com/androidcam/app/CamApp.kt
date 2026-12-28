package com.androidcam.app

import android.app.Application

class CamApp : Application() {
    override fun onCreate() {
        super.onCreate()
        StreamStore.refreshNetwork()
    }
}
