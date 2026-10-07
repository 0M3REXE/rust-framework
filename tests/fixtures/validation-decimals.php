<?php

// Decimal-place and exact multiple rules, including JSON representation differences.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$translations = require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', $translations);
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));
$fixtures = [];
$message = fn ($rule, $args) => str_replace([':attribute', ':decimal', ':value'],
    ['Amount', implode('-', $args), (string) $args[0]], $translations[$rule]);
$record = function ($rule, $args, $input, $nullable, $omegaErrors = null) use ($factory, &$fixtures) {
    $rules = [$rule.':'.implode(',', $args)];
    if ($nullable) { $rules[] = 'nullable'; }
    $errors = (object) $factory->make($input, ['amount' => $rules], [], ['amount' => 'Amount'])->errors()->messages();
    $fixture = ['rule' => $rule, 'args' => $args, 'nullable' => $nullable, 'input' => (object) $input, 'errors' => $errors];
    if ($omegaErrors !== null && (object) $omegaErrors != $errors) {
        $fixture['omega_errors'] = (object) $omegaErrors;
    }
    $fixtures[] = $fixture;
};
$values = [null, '', " \t\n", false, true, [], ['x'], ['amount' => '12.50'],
    'text', 'NaN', 'inf', '0x10', 0, 1, -1, 12, 9007199254740993,
    '0', '-0', '0001', '+1', '12', '12.', '.5', '-.50', '+12.50', '12.00', '12.5', '12.50',
    '12.500', '12.345', '0.00', '-0.00', ' 12.50 ', "12.50\n", "12.50\0", '1e3', '1e-3', '1e-100', '1e999',
    '0.9', '0.75', '10.5', '-10.5', '31.6', '１２.５０',
    '9007199254740993.00', '18446744073709551615',
    '340282366920938463463374607431768211455', '1.88888888888888888888'];
$decimalSets = [[0], [1], [2], [0, 2], [2, 4], [2, 2], [20]];
foreach (['decimal' => $decimalSets, 'multiple_of' => [[0], [1], [2], [12], [0.01], [0.05], [0.1], [0.3], [-0.5]]] as $rule => $sets) {
    foreach ($sets as $args) {
        foreach ([false, true] as $nullable) {
            foreach ([[], ...array_map(fn ($value) => ['amount' => $value], $values)] as $input) {
                // Omega's numeric domain requires a finite float interpretation as well as exact decimal digits.
                $override = ($input['amount'] ?? null) === '1e999'
                    || ($rule === 'decimal' && ($input['amount'] ?? null) === "12.50\n")
                    ? ['amount' => [$message($rule, $args)]] : null;
                $record($rule, $args, $input, $nullable, $override);
            }
        }
    }
}
// JSON numbers lose their submitted spelling. Serde retains .0 on these integral floats;
// PHP's string cast removes it. Strings and form values keep the original decimal places.
foreach ($decimalSets as $args) {
    foreach ([[0.0, 1], [-0.0, 1], [1.0, 1], [12.0, 1], [0.1, 1], [0.25, 2], [12.5, 1], [12.125, 3]] as [$value, $places]) {
        $valid = $places >= $args[0] && $places <= ($args[1] ?? $args[0]);
        $record('decimal', $args, ['amount' => $value], false,
            $valid ? [] : ['amount' => [$message('decimal', $args)]]);
    }
}
foreach ([0.0, -0.0, 0.9, 0.75, 10.5, -10.5, 31.6] as $value) {
    foreach ([0.01, 0.05, 0.1, 0.3, -0.5, 0] as $divisor) {
        $record('multiple_of', [$divisor], ['amount' => $value], false);
    }
}
file_put_contents(__DIR__.'/validation-decimals.json', "[\n".implode(",\n", array_map(fn ($fixture) => json_encode($fixture, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES | JSON_PRESERVE_ZERO_FRACTION), $fixtures))."\n]\n");
