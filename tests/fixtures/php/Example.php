<?php
// Example.php — a realistic PHP source exercising every reported kind.

namespace App\Models;

use App\User;
use App\Order;
use App\Contracts\Payable;

/**
 * A class implementing an interface with methods.
 */
class Account implements Payable
{
    private int $balance;
    protected string $name;

    public function __construct(string $name, int $balance = 0)
    {
        $this->name = $name;
        $this->balance = $balance;
    }

    public function deposit(int $amount): void
    {
        $this->balance += $amount;
    }

    public function getBalance(): int
    {
        return $this->balance;
    }
}

/**
 * An interface defining a contract.
 */
interface Repository
{
    public function find(int $id): ?array;
    public function save(array $data): bool;
}

/**
 * A trait for logging.
 */
trait Logger
{
    public function log(string $message): void
    {
        error_log($message);
    }
}

/**
 * An enum with backed values.
 */
enum Status: string
{
    case Active = 'active';
    case Inactive = 'inactive';
    case Pending = 'pending';
}

/**
 * An abstract base class.
 */
abstract class Model
{
    use Logger;

    abstract public function toArray(): array;

    public static function create(array $data): static
    {
        return new static($data);
    }
}

/**
 * A top-level function.
 */
function formatCurrency(int $cents): string
{
    return '$' . number_format($cents / 100, 2);
}

// A constant expression in a string should not fool the scanner.
$fake = "class Fake {} /* interface AlsoFake {} */";
