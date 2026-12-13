<?php

namespace App\Service;

use App\Model\User;

class UserService {
    private array $users = [];

    public function find(int $id): ?User {
        return $this->users[$id] ?? null;
    }

    public function create(string $name): User {
        return new User($name);
    }
}

interface Repository {
    public function find(int $id): ?object;
}

trait Timestamps {
    public function touch(): void {
        $this->updatedAt = new \DateTime();
    }
}

enum Status: string {
    case Active = 'active';
    case Inactive = 'inactive';
}
