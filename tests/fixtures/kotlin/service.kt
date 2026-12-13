package com.example.app

import kotlinx.coroutines.*

class UserService {
    fun find(id: Int): User? {
        return users[id]
    }

    suspend fun create(name: String): User {
        return User(name)
    }
}

interface Repository {
    fun find(id: Int): User?
}

enum Status { ACTIVE, INACTIVE }

typealias UserId = Int
